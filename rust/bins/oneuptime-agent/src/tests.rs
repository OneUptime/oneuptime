use super::service_controllers::*;
use super::*;
use clap::Parser;
use ou_agent::config::{CollectorKind, HostConfigFile};
use ou_agent::framework::{CollectorContext, CollectorRegistry};
use ou_config::EnvSource;
use std::fs::{self};
use std::path::{Path, PathBuf};
#[cfg(not(test))]
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
#[cfg(not(test))]
use tracing::error;

use ou_agent::framework::{AgentResult, Collector};
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Debug, Default)]
struct MockController {
    calls: AtomicUsize,
    fail_status: bool,
    stopped_status: bool,
}

impl ServiceController for MockController {
    fn install(&self, _service: &str, _exec_path: &Path) -> Result<String, String> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok("/etc/systemd/system/oneuptime-infrastructure-agent.service".to_string())
    }

    fn enable(&self, _service: &str) -> Result<String, String> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok("enabled".to_string())
    }

    fn start(&self, _service: &str) -> Result<String, String> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok("started".to_string())
    }

    fn stop(&self, _service: &str) -> Result<String, String> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok("stopped".to_string())
    }

    fn restart(&self, _service: &str) -> Result<String, String> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok("restarted".to_string())
    }

    fn disable(&self, _service: &str) -> Result<String, String> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok("disabled".to_string())
    }

    fn uninstall(&self, _service: &str) -> Result<String, String> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok("uninstalled".to_string())
    }

    fn status(&self, _service: &str) -> Result<String, String> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        if self.fail_status {
            Err("not installed".to_string())
        } else if self.stopped_status {
            Ok("inactive".to_string())
        } else {
            Ok("active".to_string())
        }
    }

    fn logs(&self, _service: &str, _lines: usize, _follow: bool) -> Result<String, String> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok("line1\nline2".to_string())
    }
}

#[derive(Debug)]
struct IdleCollector {
    name: &'static str,
}

#[async_trait::async_trait]
impl Collector for IdleCollector {
    fn name(&self) -> &'static str {
        self.name
    }

    async fn run(
        &self,
        _ctx: CollectorContext,
        mut shutdown: watch::Receiver<bool>,
    ) -> AgentResult<()> {
        if !*shutdown.borrow() {
            let _ = shutdown.changed().await;
        }
        Ok(())
    }
}

fn test_registry() -> CollectorRegistry {
    let mut reg = CollectorRegistry::new();
    reg.register(
        CollectorKind::Host,
        Arc::new(IdleCollector { name: "host" }),
    );
    reg.register(
        CollectorKind::K8sLogs,
        Arc::new(IdleCollector { name: "k8s-logs" }),
    );
    reg
}

#[test]
fn agent_cli_validates_collectors_and_check_config() -> Result<(), Box<dyn std::error::Error>> {
    let out = run_agent_cli(
        [
            "oneuptime-agent",
            "--collector",
            "host,k8s-logs,resource-ai",
            "--health-host",
            "127.0.0.1",
            "--health-port",
            "14144",
            "--check-config",
        ],
        &EnvSource::from_pairs([("ONEUPTIME_URL", "https://status.example.com")]),
    )?;
    assert!(out.contains("k8s-logs"));
    assert!(out.contains("resource-ai"));
    assert!(out.contains("127.0.0.1:14144"));
    assert!(out.contains("https://status.example.com"));

    assert!(run_agent_cli(
        ["oneuptime-agent", "--collector", "vmware"],
        &EnvSource::new()
    )
    .is_err());
    assert!(run_agent_cli(["oneuptime-agent", "--collector", ""], &EnvSource::new()).is_err());
    assert!(run_agent_cli(["oneuptime-agent", "--unknown-flag"], &EnvSource::new()).is_err());
    assert_eq!(AGENT_SUPPORTED_COLLECTORS.len(), 10);
    Ok(())
}

#[tokio::test]
async fn configure_status_service_commands_and_uninstall_work(
) -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let cfg_path = dir.path().join("config.json");
    let env = EnvSource::from_pairs([(
        "ONEUPTIME_AGENT_CONFIG_PATH",
        cfg_path.display().to_string(),
    )]);
    let ctrl = MockController::default();
    let reg = test_registry();
    let (_tx, rx) = watch::channel(false);

    // Configure validation errors
    assert!(execute_cli(
        [
            "oneuptime-agent",
            "configure",
            "--secret-key",
            "",
            "--oneuptime-url",
            "https://oneuptime.com"
        ],
        env.clone(),
        &ctrl,
        &reg,
        rx.clone(),
    )
    .await
    .is_err());
    assert!(execute_cli(
        [
            "oneuptime-agent",
            "configure",
            "--secret-key",
            "abc12345",
            "--oneuptime-url",
            "ftp://bad"
        ],
        env.clone(),
        &ctrl,
        &reg,
        rx.clone(),
    )
    .await
    .is_err());

    // Valid configure writes config.json, installs service, and prints documented message
    let cfg_human = execute_cli(
        [
            "oneuptime-agent",
            "configure",
            "--secret-key",
            "super-secret-key",
            "--oneuptime-url",
            "https://oneuptime.com/",
            "--proxy-url",
            "http://proxy.local",
            "--proxy-port",
            "8080",
        ],
        env.clone(),
        &ctrl,
        &reg,
        rx.clone(),
    )
    .await?
    .unwrap_or_default();
    assert_eq!(
        cfg_human,
        "Service installed. Run the service using 'oneuptime-infrastructure-agent start'"
    );
    assert!(cfg_path.exists());

    // --json mode prints masked secret
    let cfg_out = execute_cli(
        [
            "oneuptime-agent",
            "configure",
            "--secret-key",
            "super-secret-key",
            "--oneuptime-url",
            "https://oneuptime.com/",
            "--proxy-url",
            "http://proxy.local",
            "--proxy-port",
            "8080",
            "--json",
        ],
        env.clone(),
        &ctrl,
        &reg,
        rx.clone(),
    )
    .await?;
    let cfg_text = cfg_out.unwrap_or_default();
    assert!(cfg_text.contains("[REDACTED] (16 characters)"));
    assert!(!cfg_text.contains("super-secret-key"));
    assert!(cfg_path.exists());

    // Status prints documented human text by default, and JSON with --json
    let status_human = execute_cli(
        ["oneuptime-agent", "status"],
        env.clone(),
        &ctrl,
        &reg,
        rx.clone(),
    )
    .await?
    .unwrap_or_default();
    assert_eq!(status_human, "Service is running");

    let stopped_ctrl = MockController {
        calls: AtomicUsize::new(0),
        fail_status: false,
        stopped_status: true,
    };
    let status_stopped = execute_cli(
        ["oneuptime-agent", "status"],
        env.clone(),
        &stopped_ctrl,
        &reg,
        rx.clone(),
    )
    .await?
    .unwrap_or_default();
    assert_eq!(status_stopped, "Service is stopped");

    let status_out = execute_cli(
        ["oneuptime-agent", "status", "--json"],
        env.clone(),
        &ctrl,
        &reg,
        rx.clone(),
    )
    .await?
    .unwrap_or_default();
    assert!(status_out.contains("\"serviceState\":\"active\""));
    assert!(status_out.contains("\"present\":true"));

    // Start, stop, restart, logs
    for sub in ["start", "stop", "restart"] {
        let out = execute_cli(
            ["oneuptime-agent", sub],
            env.clone(),
            &ctrl,
            &reg,
            rx.clone(),
        )
        .await?
        .unwrap_or_default();
        assert!(out.contains(sub));
    }
    let logs_env = EnvSource::from_pairs([
        (
            "ONEUPTIME_AGENT_CONFIG_PATH",
            cfg_path.display().to_string(),
        ),
        (
            "ONEUPTIME_AGENT_LOG_PATH",
            dir.path().join("no-such-agent.log").display().to_string(),
        ),
    ]);
    let logs_out = execute_cli(
        ["oneuptime-agent", "logs", "-n", "25", "-f"],
        logs_env,
        &ctrl,
        &reg,
        rx.clone(),
    )
    .await?
    .unwrap_or_default();
    assert!(logs_out.contains("line1"));

    // Check-config via execute_cli
    let check_out = execute_cli(
        ["oneuptime-agent", "--collector", "host", "--check-config"],
        env.clone(),
        &ctrl,
        &reg,
        rx.clone(),
    )
    .await?
    .unwrap_or_default();
    assert!(check_out.contains("\"checkConfig\":true"));

    // Uninstall stops, disables, removes unit, and deletes config.json
    let uninstall_out = execute_cli(
        ["oneuptime-agent", "uninstall"],
        env.clone(),
        &ctrl,
        &reg,
        rx.clone(),
    )
    .await?
    .unwrap_or_default();
    assert!(uninstall_out.contains("\"configRemoved\":true"));
    assert!(!cfg_path.exists());

    // Start fails cleanly without config.json
    assert!(execute_cli(
        ["oneuptime-agent", "start"],
        env.clone(),
        &ctrl,
        &reg,
        rx.clone(),
    )
    .await
    .is_err());

    // Failing status exits with error (non-zero when service does not exist)
    let fail_ctrl = MockController {
        calls: AtomicUsize::new(0),
        fail_status: true,
        stopped_status: false,
    };
    assert!(execute_cli(
        ["oneuptime-agent", "status"],
        env.clone(),
        &fail_ctrl,
        &reg,
        rx.clone(),
    )
    .await
    .is_err());

    let uninstall2 = execute_cli(["oneuptime-agent", "uninstall"], env, &ctrl, &reg, rx)
        .await?
        .unwrap_or_default();
    assert!(uninstall2.contains("\"configRemoved\":false"));
    Ok(())
}

#[tokio::test]
async fn daemon_default_and_run_subcommand_start_health_server_and_shut_down(
) -> Result<(), Box<dyn std::error::Error>> {
    let ctrl = MockController::default();
    let reg = test_registry();
    let env = EnvSource::new();

    // Default daemon mode with ephemeral health port (0)
    let (tx, rx) = watch::channel(false);
    let reg_ref = &reg;
    let run_fut = execute_cli(
        [
            "oneuptime-agent",
            "--collector",
            "host,k8s-logs",
            "--health-host",
            "127.0.0.1",
            "--health-port",
            "0",
        ],
        env.clone(),
        &ctrl,
        reg_ref,
        rx,
    );
    let stopper = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let _ = tx.send(true);
    };
    let (res, ()) = tokio::join!(run_fut, stopper);
    assert!(res.is_ok());

    // `run` subcommand with --no-health-server
    let (tx2, rx2) = watch::channel(false);
    let run_fut2 = execute_cli(
        [
            "oneuptime-agent",
            "--no-health-server",
            "run",
            "--collector",
            "host",
        ],
        env.clone(),
        &ctrl,
        reg_ref,
        rx2,
    );
    let stopper2 = async {
        tokio::time::sleep(Duration::from_millis(30)).await;
        let _ = tx2.send(true);
    };
    let (res2, ()) = tokio::join!(run_fut2, stopper2);
    assert!(res2.is_ok());

    // Invalid health bind address fails cleanly
    let (_tx3, rx3) = watch::channel(true);
    let bad_addr = execute_cli(
        [
            "oneuptime-agent",
            "--collector",
            "host",
            "--health-host",
            "not-an-ip",
            "--health-port",
            "0",
        ],
        env,
        &ctrl,
        reg_ref,
        rx3,
    )
    .await;
    assert!(bad_addr.is_err());

    // Default production registry builds cleanly
    let prod_reg = build_default_registry();
    assert_eq!(prod_reg.registered_kinds().len(), 10);
    Ok(())
}

#[test]
fn systemd_controller_exercises_all_methods_and_errors() -> Result<(), Box<dyn std::error::Error>> {
    let def = SystemdController::default();
    assert!(format!("{def:?}").contains("systemctl"));
    let unit_dir = tempfile::tempdir()?;
    let echo_ctrl = SystemdController::with_binaries_and_unit_dir("echo", "echo", unit_dir.path());
    let installed = echo_ctrl.install(INFRA_SERVICE_NAME, Path::new("/usr/bin/oneuptime-agent"))?;
    let unit_path = echo_ctrl.unit_file_path(INFRA_SERVICE_NAME);
    assert_eq!(installed, unit_path.display().to_string());
    let unit_text = fs::read_to_string(&unit_path)?;
    assert!(unit_text.contains("ExecStart=\"/usr/bin/oneuptime-agent\" run"));
    assert!(unit_text.contains("RestartSec=120s"));
    assert!(unit_text.contains("WantedBy=multi-user.target"));

    assert!(echo_ctrl.enable(INFRA_SERVICE_NAME)?.contains("enable"));
    assert!(echo_ctrl.start(INFRA_SERVICE_NAME)?.contains("start"));
    assert!(echo_ctrl.stop(INFRA_SERVICE_NAME)?.contains("stop"));
    assert!(echo_ctrl.restart(INFRA_SERVICE_NAME)?.contains("restart"));
    assert!(echo_ctrl.disable(INFRA_SERVICE_NAME)?.contains("disable"));
    assert!(echo_ctrl.status(INFRA_SERVICE_NAME)?.contains("is-active"));
    assert!(echo_ctrl
        .logs(INFRA_SERVICE_NAME, 50, false)?
        .contains("50"));
    // Follow mode streams directly (returns empty Ok when command succeeds)
    assert!(echo_ctrl.logs(INFRA_SERVICE_NAME, 10, true).is_ok());

    // Uninstall removes the unit file
    let removed_msg = echo_ctrl.uninstall(INFRA_SERVICE_NAME)?;
    assert!(removed_msg.contains("removed"));
    assert!(!unit_path.exists());

    let true_ctrl = SystemdController::with_binaries("true", "true");
    let empty_status = handle_status(&StatusArgs { json: true }, &true_ctrl, &EnvSource::new())?;
    assert!(empty_status.contains("\"serviceState\":\"active\""));

    let fail_ctrl =
        SystemdController::with_binaries_and_unit_dir("false", "false", unit_dir.path());
    assert!(fail_ctrl.start(INFRA_SERVICE_NAME).is_err());
    let missing = SystemdController::run_cmd("/nonexistent-oneuptime-binary-xyz", &[]);
    assert!(missing.is_err());

    // Uninstall succeeds gracefully even when systemctl fails and unit is absent
    let dir = tempfile::tempdir()?;
    let env = EnvSource::from_pairs([(
        "ONEUPTIME_AGENT_CONFIG_PATH",
        dir.path().join("missing.json").display().to_string(),
    )]);
    let u = handle_uninstall(&fail_ctrl, &env)?;
    assert!(u.contains("unit not present"));

    // LaunchdController exercises install/uninstall/status
    let plist_dir = tempfile::tempdir()?;
    let log_file = plist_dir.path().join("agent.log");
    append_rotated_log_line(&log_file, "first line", 64)?;
    append_rotated_log_line(&log_file, "second line", 64)?;
    assert!(read_log_file_tail(&log_file, 1)?.contains("second line"));
    let launchd = LaunchdController::with_paths("echo", plist_dir.path(), &log_file);
    launchd.install(
        INFRA_SERVICE_NAME,
        Path::new("/usr/local/bin/oneuptime-agent"),
    )?;
    assert!(launchd.plist_path().exists());
    let plist_text = fs::read_to_string(launchd.plist_path())?;
    assert!(plist_text.contains(LAUNCHD_SERVICE_LABEL));
    assert!(plist_text.contains("<integer>120</integer>"));
    assert!(launchd
        .logs(INFRA_SERVICE_NAME, 5, false)?
        .contains("first line"));
    launchd.uninstall(INFRA_SERVICE_NAME)?;
    assert!(!launchd.plist_path().exists());

    // Rotation triggers when size exceeds max_bytes
    let rot_log = plist_dir.path().join("rot.log");
    append_rotated_log_line(&rot_log, &"x".repeat(40), 32)?;
    append_rotated_log_line(&rot_log, "after-rotate", 32)?;
    assert!(PathBuf::from(format!("{}.1", rot_log.display())).exists());
    assert_eq!(read_log_file_tail(&rot_log, 10)?, "after-rotate");
    Ok(())
}

#[tokio::test]
async fn execute_cli_rejects_empty_collector_in_daemon_and_run(
) -> Result<(), Box<dyn std::error::Error>> {
    let ctrl = MockController::default();
    let reg = test_registry();
    let (_tx, rx) = watch::channel(true);
    assert!(execute_cli(
        ["oneuptime-agent", "--collector", ""],
        EnvSource::new(),
        &ctrl,
        &reg,
        rx.clone(),
    )
    .await
    .is_err());
    assert!(execute_cli(
        ["oneuptime-agent", "run", "--collector", ""],
        EnvSource::new(),
        &ctrl,
        &reg,
        rx.clone(),
    )
    .await
    .is_err());

    // Invalid proxy URL triggers build_http_client error in run_daemon
    assert!(execute_cli(
        [
            "oneuptime-agent",
            "--no-health-server",
            "--collector",
            "host"
        ],
        EnvSource::from_pairs([("HTTPS_PROXY", "://bad proxy")]),
        &ctrl,
        &reg,
        rx.clone(),
    )
    .await
    .is_err());

    // Port conflict triggers health bind error
    let occupied = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = occupied.local_addr()?.port().to_string();
    assert!(execute_cli(
        [
            "oneuptime-agent",
            "--collector",
            "host",
            "--health-host",
            "127.0.0.1",
            "--health-port",
            &port,
        ],
        EnvSource::new(),
        &ctrl,
        &reg,
        rx.clone(),
    )
    .await
    .is_err());
    drop(occupied);

    // Unregistered collector triggers run_selected error
    assert!(execute_cli(
        [
            "oneuptime-agent",
            "--no-health-server",
            "--collector",
            "proxmox",
        ],
        EnvSource::new(),
        &ctrl,
        &reg,
        rx,
    )
    .await
    .is_err());

    // Exercise derived Debug impls on CLI structs & test helpers
    for argv in [
        vec!["oneuptime-agent", "start"],
        vec!["oneuptime-agent", "run", "--collector", "host"],
        vec!["oneuptime-agent", "logs", "-n", "10"],
        vec![
            "oneuptime-agent",
            "configure",
            "--secret-key",
            "k",
            "--oneuptime-url",
            "https://x",
        ],
    ] {
        let parsed = AgentCli::try_parse_from(argv)?;
        assert!(!format!("{parsed:?}").is_empty());
    }
    assert!(!format!("{ctrl:?}").is_empty());
    assert!(!format!("{:?}", IdleCollector { name: "host" }).is_empty());
    Ok(())
}

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn check_config_reports_an_invalid_health_port() -> TestResult {
    let err = run_agent_cli(
        ["oneuptime-agent", "--check-config"],
        &EnvSource::from_pairs([("HEALTH_PORT", "http")]),
    )
    .err()
    .ok_or("a HEALTH_PORT that is not a number is refused")?;
    assert!(err.contains("HEALTH_PORT"), "{err}");
    Ok(())
}

#[tokio::test]
async fn unknown_flags_are_rejected() -> TestResult {
    let (_tx, rx) = watch::channel(true);
    let err = execute_cli(
        ["oneuptime-agent", "--bogus"],
        EnvSource::new(),
        &MockController::default(),
        &test_registry(),
        rx,
    )
    .await
    .err()
    .ok_or("an unknown flag is refused")?;
    assert!(err.contains("--bogus"), "{err}");
    Ok(())
}

#[tokio::test]
async fn configure_reports_a_config_path_it_cannot_write() -> TestResult {
    let file = tempfile::NamedTempFile::new()?;
    let below_file = file.path().join("config.json");
    let (_tx, rx) = watch::channel(true);
    let err = execute_cli(
        [
            "oneuptime-agent",
            "configure",
            "--secret-key",
            "k",
            "--oneuptime-url",
            "https://oneuptime.com",
        ],
        EnvSource::from_pairs([(
            "ONEUPTIME_AGENT_CONFIG_PATH",
            below_file.display().to_string(),
        )]),
        &MockController::default(),
        &test_registry(),
        rx,
    )
    .await
    .err()
    .ok_or("a config path below a regular file cannot be written")?;
    assert!(err.starts_with("config I/O error"), "{err}");
    Ok(())
}

#[tokio::test]
async fn uninstall_reports_a_config_path_it_cannot_remove() -> TestResult {
    // The config path names a directory, which is not removed as a file.
    let dir = tempfile::tempdir()?;
    let ctrl = MockController::default();
    let (_tx, rx) = watch::channel(true);
    let err = execute_cli(
        ["oneuptime-agent", "uninstall"],
        EnvSource::from_pairs([(
            "ONEUPTIME_AGENT_CONFIG_PATH",
            dir.path().display().to_string(),
        )]),
        &ctrl,
        &test_registry(),
        rx,
    )
    .await
    .err()
    .ok_or("a directory is not removed as a config file")?;
    assert!(err.starts_with("config I/O error"), "{err}");
    // The service uninstall ran before config removal failed.
    assert_eq!(ctrl.calls.load(Ordering::Relaxed), 1);
    Ok(())
}

#[tokio::test]
async fn host_collector_starts_without_binding_health_port_by_default() -> TestResult {
    let ctrl = MockController::default();
    let reg = test_registry();
    // Even if default port 13133 is unavailable or unset, standalone `--collector host`
    // does not bind any health listener by default.
    let (tx, rx) = watch::channel(false);
    let run_fut = execute_cli(
        ["oneuptime-agent", "--collector", "host"],
        EnvSource::new(),
        &ctrl,
        &reg,
        rx,
    );
    let stopper = async {
        tokio::time::sleep(Duration::from_millis(30)).await;
        let _ = tx.send(true);
    };
    let (res, ()) = tokio::join!(run_fut, stopper);
    assert!(res.is_ok(), "{res:?}");
    Ok(())
}

#[tokio::test]
async fn daemon_reports_an_invalid_health_port() -> TestResult {
    let (_tx, rx) = watch::channel(true);
    let err = execute_cli(
        ["oneuptime-agent", "--collector", "host"],
        EnvSource::from_pairs([("HEALTH_PORT", "http")]),
        &MockController::default(),
        &test_registry(),
        rx,
    )
    .await
    .err()
    .ok_or("a HEALTH_PORT that is not a number is refused")?;
    assert!(err.contains("HEALTH_PORT"), "{err}");
    Ok(())
}

#[tokio::test]
async fn daemon_reports_an_unusable_retry_wal_dir() -> TestResult {
    let file = tempfile::NamedTempFile::new()?;
    let (_tx, rx) = watch::channel(true);
    let err = execute_cli(
        [
            "oneuptime-agent",
            "--no-health-server",
            "--collector",
            "host",
        ],
        EnvSource::from_pairs([(
            "ONEUPTIME_AGENT_WAL_DIR",
            file.path().join("wal").display().to_string(),
        )]),
        &MockController::default(),
        &test_registry(),
        rx,
    )
    .await
    .err()
    .ok_or("a WAL dir below a regular file cannot be opened")?;
    assert!(err.contains("failed to open OTLP retry WAL"), "{err}");
    Ok(())
}

#[tokio::test]
async fn resource_ai_subcommands_expose_openstack_policy_and_guard() -> TestResult {
    let (_tx, rx) = watch::channel(true);
    let ctrl = MockController::default();
    let reg = test_registry();

    // routes
    let routes_json = execute_cli(
        ["oneuptime-agent", "resource-ai", "routes"],
        EnvSource::new(),
        &ctrl,
        &reg,
        rx.clone(),
    )
    .await?
    .ok_or("routes output missing")?;
    let routes: Vec<serde_json::Value> = serde_json::from_str(&routes_json)?;
    assert!(routes.len() > 30);
    assert!(routes
        .iter()
        .any(|r| r["command"] == "compute service list" && r["service"] == "compute"));

    // evaluate
    let eval_json = execute_cli(
        [
            "oneuptime-agent",
            "resource-ai",
            "evaluate",
            "--resource-type",
            "openstack",
            "--",
            "openstack",
            "compute",
            "service",
            "list",
        ],
        EnvSource::new(),
        &ctrl,
        &reg,
        rx.clone(),
    )
    .await?
    .ok_or("evaluate output missing")?;
    let eval: serde_json::Value = serde_json::from_str(&eval_json)?;
    assert_eq!(eval["tier"], "Read");

    // dry-run-command
    let dry_json = execute_cli(
        [
            "oneuptime-agent",
            "resource-ai",
            "dry-run-command",
            "--command",
            "openstack compute service set --enable compute-01 nova-compute",
        ],
        EnvSource::new(),
        &ctrl,
        &reg,
        rx.clone(),
    )
    .await?
    .ok_or("dry-run output missing")?;
    let dry: serde_json::Value = serde_json::from_str(&dry_json)?;
    assert_eq!(
        dry["dryRunCommand"],
        "openstack dry-run compute service set --enable compute-01 nova-compute"
    );

    // auto-exec ladder for server evacuate always requires human approval
    let auto_json = execute_cli(
        [
            "oneuptime-agent",
            "resource-ai",
            "auto-exec",
            "--bypass-approval",
            "--allowlist",
            "openstack server evacuate 11111111-1111-4111-8111-111111111111",
            "--command",
            "openstack server evacuate 11111111-1111-4111-8111-111111111111",
        ],
        EnvSource::new(),
        &ctrl,
        &reg,
        rx.clone(),
    )
    .await?
    .ok_or("auto-exec output missing")?;
    let auto: serde_json::Value = serde_json::from_str(&auto_json)?;
    assert_eq!(auto["verdict"], "RequiresApproval");
    assert_eq!(auto["requiresHuman"], true);

    // exec --prepare-only refuses writes when ONEUPTIME_AI_ALLOW_WRITES is unset
    let exec_json = execute_cli(
        [
            "oneuptime-agent",
            "resource-ai",
            "exec",
            "--prepare-only",
            "--origin",
            "AiRemediation",
            "--tier",
            "SafeWrite",
            "--",
            "openstack",
            "compute",
            "service",
            "set",
            "--enable",
            "compute-01",
            "nova-compute",
        ],
        EnvSource::from_pairs([
            ("ONEUPTIME_AI_AGENT_RESOURCE_TYPE", "openstack"),
            ("OPENSTACK_CLOUD_NAME", "rig"),
        ]),
        &ctrl,
        &reg,
        rx,
    )
    .await?
    .ok_or("exec output missing")?;
    let exec_val: serde_json::Value = serde_json::from_str(&exec_json)?;
    assert_eq!(exec_val["allowWrites"], false);
    assert!(exec_val["refusal"].is_string());
    Ok(())
}

/// A `launchctl` that records each call in `calls` and answers `list`
/// as launchd does for a job it runs (`running`), knows without a
/// process (`loaded`) or does not know (anything else: exit 113).
#[cfg(unix)]
fn fake_launchctl(dir: &Path, job: &str) -> Result<(PathBuf, PathBuf), std::io::Error> {
    use std::os::unix::fs::PermissionsExt;
    let calls = dir.join("calls");
    let program = dir.join("launchctl");
    fs::write(
        &program,
        format!(
            "#!/bin/sh\n\
echo \"$*\" >> '{calls}'\n\
if [ \"$1\" = list ]; then\n\
  case '{job}' in\n\
running) printf '{{\\n\\t\"PID\" = 4242;\\n\\t\"Label\" = \"%s\";\\n}};\\n' \"$2\" ;;\n\
loaded) printf '{{\\n\\t\"LastExitStatus\" = 0;\\n\\t\"Label\" = \"%s\";\\n}};\\n' \"$2\" ;;\n\
*) echo 'Could not find service \"'\"$2\"'\" in domain for port' >&2; exit 113 ;;\n\
  esac\n\
fi\n",
            calls = calls.display()
        ),
    )?;
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755))?;
    Ok((program, calls))
}

/// The Go agent's launchd job: its label and plist, `configure` writing
/// the plist only, `start` loading it, `stop` unloading it (`launchctl
/// stop` would see launchd start the KeepAlive job again), and `status`
/// reading an unloaded job's plist as a stopped agent.
#[cfg(unix)]
#[test]
fn launchd_controller_manages_the_go_agents_job() -> TestResult {
    assert_eq!(LAUNCHD_SERVICE_LABEL, "oneuptime-infrastructure-agent");
    let dir = tempfile::tempdir()?;
    let plist_dir = dir.path().join("LaunchDaemons");
    let log = dir.path().join("agent.log");
    let plist = plist_dir.join("oneuptime-infrastructure-agent.plist");
    let plist_arg = plist.display().to_string();

    for (job, expected) in [("running", "active"), ("loaded", "inactive")] {
        let (launchctl, _) = fake_launchctl(dir.path(), job)?;
        let ctrl = LaunchdController::with_paths(launchctl.display().to_string(), &plist_dir, &log);
        assert_eq!(ctrl.status(INFRA_SERVICE_NAME)?, expected);
    }

    let (launchctl, calls) = fake_launchctl(dir.path(), "unknown")?;
    let ctrl = LaunchdController::with_paths(launchctl.display().to_string(), &plist_dir, &log);
    let not_installed = ctrl.status(INFRA_SERVICE_NAME);
    assert!(
        matches!(&not_installed, Err(e) if e.contains("not installed")),
        "{not_installed:?}"
    );
    assert!(ctrl.enable(INFRA_SERVICE_NAME).is_err());
    fs::remove_file(&calls)?;

    assert_eq!(
        ctrl.install(
            INFRA_SERVICE_NAME,
            Path::new("/usr/local/bin/oneuptime-infrastructure-agent")
        )?,
        plist_arg
    );
    let text = fs::read_to_string(&plist)?;
    assert!(text.contains("<string>oneuptime-infrastructure-agent</string>"));
    assert!(text.contains(
        "<string>/usr/local/bin/oneuptime-infrastructure-agent</string>\n<string>run</string>"
    ));
    assert!(text.contains("<key>KeepAlive</key>\n<true/>"));
    // configure loads nothing: start does.
    assert!(!calls.exists());
    // Unloaded by stop, with the plist in place: stopped.
    assert_eq!(ctrl.status(INFRA_SERVICE_NAME)?, "inactive");

    ctrl.enable(INFRA_SERVICE_NAME)?;
    ctrl.start(INFRA_SERVICE_NAME)?;
    ctrl.stop(INFRA_SERVICE_NAME)?;
    ctrl.restart(INFRA_SERVICE_NAME)?;
    ctrl.uninstall(INFRA_SERVICE_NAME)?;
    assert!(!plist.exists());
    let recorded = fs::read_to_string(&calls)?;
    assert_eq!(
        recorded.lines().collect::<Vec<_>>(),
        [
            format!("list {LAUNCHD_SERVICE_LABEL}"),
            format!("load -w {plist_arg}"),
            format!("start {LAUNCHD_SERVICE_LABEL}"),
            format!("unload {plist_arg}"),
            format!("unload {plist_arg}"),
            format!("load -w {plist_arg}"),
            format!("start {LAUNCHD_SERVICE_LABEL}"),
            format!("unload -w {plist_arg}"),
        ]
    );
    Ok(())
}

/// What the service commands say on a Linux system with no supported init system
/// (neither systemd, OpenRC, nor SysV init).
const ON_NO_INIT_LINUX: &str = "This system (Minimal Linux) does not run systemd, OpenRC, or SysV init, so the OneUptime infrastructure agent cannot install itself as a service here. The agent runs as a service on Linux (systemd, OpenRC, or SysV), FreeBSD, OpenBSD, macOS, and Windows: see https://oneuptime.com/docs/monitor/server-monitor#supported-systems";

/// The service commands' isolated environment where systemd, OpenRC, and SysV
/// probes all point inside `dir` rather than the host filesystem.
fn isolated_linux_env(dir: &Path, systemd: bool) -> Result<EnvSource, std::io::Error> {
    let runtime_dir = dir.join("run-systemd-system");
    if systemd {
        fs::create_dir_all(&runtime_dir)?;
    }
    let os_release = dir.join("os-release");
    fs::write(
        &os_release,
        "NAME=\"Minimal Linux\"\nID=minimal\nPRETTY_NAME=\"Minimal Linux\"\n",
    )?;
    let systemctl = if systemd {
        "echo".to_string()
    } else {
        dir.join("no-systemctl").display().to_string()
    };
    Ok(EnvSource::from_pairs([
        (
            "ONEUPTIME_AGENT_CONFIG_PATH",
            dir.join("config.json").display().to_string(),
        ),
        (
            "ONEUPTIME_AGENT_LOG_PATH",
            dir.join("agent.log").display().to_string(),
        ),
        (
            "ONEUPTIME_AGENT_SYSTEMD_UNIT_DIR",
            dir.join("systemd").display().to_string(),
        ),
        (
            "ONEUPTIME_AGENT_SYSTEMD_RUNTIME_DIR",
            runtime_dir.display().to_string(),
        ),
        (
            "ONEUPTIME_AGENT_OPENRC_RUNTIME_DIR",
            dir.join("no-run-openrc").display().to_string(),
        ),
        (
            "ONEUPTIME_AGENT_OPENRC_RUN_BIN",
            dir.join("no-openrc-run").display().to_string(),
        ),
        (
            "ONEUPTIME_AGENT_SYSV_INIT_DIR",
            dir.join("no-sysv-init-d").display().to_string(),
        ),
        (
            "ONEUPTIME_AGENT_OS_RELEASE",
            os_release.display().to_string(),
        ),
        ("ONEUPTIME_AGENT_SYSTEMCTL_BIN", systemctl.clone()),
        ("ONEUPTIME_AGENT_JOURNALCTL_BIN", systemctl),
    ]))
}

const CONFIGURE: [&str; 6] = [
    "oneuptime-agent",
    "configure",
    "--secret-key",
    "super-secret-key",
    "--oneuptime-url",
    "https://oneuptime.com",
];

#[tokio::test]
async fn configure_on_a_linux_without_any_init_system_says_so_and_saves_nothing() -> TestResult {
    let dir = tempfile::tempdir()?;
    let env = isolated_linux_env(dir.path(), false)?;
    let ctrl = unix_service_controller(&env, "linux");
    let reg = test_registry();
    let (_tx, rx) = watch::channel(true);

    assert_eq!(ctrl.check_supported(), Err(ON_NO_INIT_LINUX.to_string()));
    let configured = execute_cli(CONFIGURE, env.clone(), ctrl.as_ref(), &reg, rx.clone()).await;
    assert_eq!(configured, Err(ON_NO_INIT_LINUX.to_string()));
    // No configuration saved, no unit written, not even the unit's folder made.
    assert!(!dir.path().join("config.json").exists());
    assert!(!dir.path().join("systemd").exists());
    // `configure --json`, and `configure` with a key missing, say the same.
    let mut json = CONFIGURE.to_vec();
    json.push("--json");
    let mut no_key = CONFIGURE.to_vec();
    no_key[3] = "";
    for argv in [json, no_key] {
        let out = execute_cli(argv, env.clone(), ctrl.as_ref(), &reg, rx.clone()).await;
        assert_eq!(out, Err(ON_NO_INIT_LINUX.to_string()));
    }

    // `start` says so too, not "run configure", and so does every other
    // command that would ask the init system.
    for command in ["start", "stop", "restart", "status", "logs"] {
        let out = execute_cli(
            ["oneuptime-agent", command],
            env.clone(),
            ctrl.as_ref(),
            &reg,
            rx.clone(),
        )
        .await;
        assert_eq!(out, Err(ON_NO_INIT_LINUX.to_string()), "{command}");
    }
    assert!(!dir.path().join("config.json").exists());
    assert!(!dir.path().join("systemd").exists());
    assert!(!dir.path().join("agent.log").exists());
    Ok(())
}

#[tokio::test]
async fn uninstall_on_a_linux_without_init_removes_what_an_earlier_configure_left() -> TestResult {
    let dir = tempfile::tempdir()?;
    let env = isolated_linux_env(dir.path(), false)?;
    let ctrl = unix_service_controller(&env, "linux");
    let (_tx, rx) = watch::channel(true);
    // What `configure` left there before it said the system is not
    // supported: the configuration, and a unit no systemd reads.
    let config = dir.path().join("config.json");
    HostConfigFile {
        secret_key: "super-secret-key".to_string(),
        oneuptime_url: "https://oneuptime.com".to_string(),
        ..HostConfigFile::default()
    }
    .save_to_path(&config)?;
    let unit = dir
        .path()
        .join("systemd")
        .join(format!("{INFRA_SERVICE_NAME}.service"));
    fs::create_dir_all(dir.path().join("systemd"))?;
    fs::write(
        &unit,
        render_systemd_unit(Path::new("/usr/local/bin/oneuptime-infrastructure-agent")),
    )?;

    let out = execute_cli(
        ["oneuptime-agent", "uninstall"],
        env,
        ctrl.as_ref(),
        &test_registry(),
        rx,
    )
    .await?
    .unwrap_or_default();
    let report: serde_json::Value = serde_json::from_str(&out)?;
    assert_eq!(report["status"], "uninstalled");
    assert_eq!(report["configRemoved"], true);
    assert_eq!(
        report["serviceUninstall"],
        format!("removed {}", unit.display())
    );
    assert!(!config.exists());
    assert!(!unit.exists());
    Ok(())
}

#[tokio::test]
async fn configure_where_systemd_runs_installs_the_service_as_before() -> TestResult {
    let dir = tempfile::tempdir()?;
    let env = isolated_linux_env(dir.path(), true)?;
    let ctrl = unix_service_controller(&env, "linux");
    let (_tx, rx) = watch::channel(true);

    assert_eq!(ctrl.check_supported(), Ok(()));
    let out = execute_cli(CONFIGURE, env, ctrl.as_ref(), &test_registry(), rx).await?;
    assert_eq!(
        out.as_deref(),
        Some("Service installed. Run the service using 'oneuptime-infrastructure-agent start'")
    );
    assert!(dir.path().join("config.json").exists());
    let unit = fs::read_to_string(
        dir.path()
            .join("systemd")
            .join(format!("{INFRA_SERVICE_NAME}.service")),
    )?;
    assert!(unit.contains("WantedBy=multi-user.target"), "{unit}");
    Ok(())
}

#[cfg(unix)]
fn write_recording_script(path: &Path, calls: &Path, body: &str) -> Result<(), std::io::Error> {
    use std::os::unix::fs::PermissionsExt;
    fs::write(
        path,
        format!(
            "#!/bin/sh\necho \"$0 $*\" >> '{}'\n{body}\n",
            calls.display()
        ),
    )?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn openrc_controller_manages_alpine_linux_service_lifecycle() -> TestResult {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir()?;
    let openrc_run_dir = dir.path().join("run-openrc");
    let init_dir = dir.path().join("etc-init-d");
    let calls = dir.path().join("calls");
    let rc_service = dir.path().join("rc-service");
    let rc_update = dir.path().join("rc-update");
    let state = dir.path().join("running");
    fs::create_dir_all(&openrc_run_dir)?;

    write_recording_script(
        &rc_service,
        &calls,
        &format!(
            "case \"$2\" in\n\
             start|restart) touch '{}' ;;\n\
             stop) rm -f '{}' ;;\n\
             status) [ -f '{}' ] && exit 0 || exit 3 ;;\n\
             esac",
            state.display(),
            state.display(),
            state.display()
        ),
    )?;
    write_recording_script(&rc_update, &calls, "exit 0")?;

    let mut env = isolated_linux_env(dir.path(), false)?;
    env.set(
        "ONEUPTIME_AGENT_OPENRC_RUNTIME_DIR",
        openrc_run_dir.display().to_string(),
    );
    env.set(
        "ONEUPTIME_AGENT_OPENRC_INIT_DIR",
        init_dir.display().to_string(),
    );
    env.set(
        "ONEUPTIME_AGENT_RC_SERVICE_BIN",
        rc_service.display().to_string(),
    );
    env.set(
        "ONEUPTIME_AGENT_RC_UPDATE_BIN",
        rc_update.display().to_string(),
    );

    let ctrl = unix_service_controller(&env, "linux");
    assert_eq!(ctrl.check_supported(), Ok(()));
    let reg = test_registry();
    let (_tx, rx) = watch::channel(true);

    // Before configure, status reports not installed.
    assert!(ctrl.status(INFRA_SERVICE_NAME).is_err());

    // configure writes executable OpenRC script and adds to default runlevel.
    let out = execute_cli(CONFIGURE, env.clone(), ctrl.as_ref(), &reg, rx.clone()).await?;
    assert_eq!(
        out.as_deref(),
        Some("Service installed. Run the service using 'oneuptime-infrastructure-agent start'")
    );
    let script = init_dir.join(INFRA_SERVICE_NAME);
    assert!(script.exists());
    assert_eq!(fs::metadata(&script)?.permissions().mode() & 0o111, 0o111);
    let body = fs::read_to_string(&script)?;
    assert!(body.starts_with("#!/sbin/openrc-run\n"), "{body}");
    assert!(body.contains("supervisor=\"supervise-daemon\""), "{body}");
    assert!(body.contains("respawn_delay=120"), "{body}");

    // Stopped before start, active after start, stopped after stop, active after restart.
    assert_eq!(ctrl.status(INFRA_SERVICE_NAME)?, "inactive");
    execute_cli(
        ["oneuptime-agent", "start"],
        env.clone(),
        ctrl.as_ref(),
        &reg,
        rx.clone(),
    )
    .await?;
    assert_eq!(ctrl.status(INFRA_SERVICE_NAME)?, "active");
    execute_cli(
        ["oneuptime-agent", "stop"],
        env.clone(),
        ctrl.as_ref(),
        &reg,
        rx.clone(),
    )
    .await?;
    assert_eq!(ctrl.status(INFRA_SERVICE_NAME)?, "inactive");
    execute_cli(
        ["oneuptime-agent", "restart"],
        env.clone(),
        ctrl.as_ref(),
        &reg,
        rx.clone(),
    )
    .await?;
    assert_eq!(ctrl.status(INFRA_SERVICE_NAME)?, "active");

    // uninstall stops, removes from default runlevel, deletes init script & config.json.
    execute_cli(
        ["oneuptime-agent", "uninstall"],
        env,
        ctrl.as_ref(),
        &reg,
        rx,
    )
    .await?;
    assert!(!script.exists());
    assert!(!dir.path().join("config.json").exists());
    let log = fs::read_to_string(&calls)?;
    assert!(
        log.contains("add oneuptime-infrastructure-agent default"),
        "{log}"
    );
    assert!(
        log.contains("del oneuptime-infrastructure-agent default"),
        "{log}"
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn sysv_controller_manages_non_systemd_linux_service_lifecycle() -> TestResult {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir()?;
    let init_dir = dir.path().join("etc-init-d");
    let calls = dir.path().join("calls");
    let update_rcd = dir.path().join("update-rc.d");
    fs::create_dir_all(&init_dir)?;
    write_recording_script(&update_rcd, &calls, "exit 0")?;

    let mut env = isolated_linux_env(dir.path(), false)?;
    env.set(
        "ONEUPTIME_AGENT_SYSV_INIT_DIR",
        init_dir.display().to_string(),
    );
    env.set(
        "ONEUPTIME_AGENT_SYSV_UPDATE_RCD_BIN",
        update_rcd.display().to_string(),
    );

    let ctrl = unix_service_controller(&env, "linux");
    assert_eq!(ctrl.check_supported(), Ok(()));
    let reg = test_registry();
    let (_tx, rx) = watch::channel(true);

    assert!(ctrl.status(INFRA_SERVICE_NAME).is_err());
    execute_cli(CONFIGURE, env.clone(), ctrl.as_ref(), &reg, rx.clone()).await?;
    let script = init_dir.join(INFRA_SERVICE_NAME);
    assert!(script.exists());
    assert_eq!(fs::metadata(&script)?.permissions().mode() & 0o111, 0o111);
    let body = fs::read_to_string(&script)?;
    assert!(body.contains("### BEGIN INIT INFO"), "{body}");
    assert!(body.contains("Provides:          oneuptime-infrastructure-agent"));

    // Replace script with a deterministic stub so status/start/stop don't touch /var/run.
    let running = dir.path().join("sysv-running");
    write_recording_script(
        &script,
        &calls,
        &format!(
            "case \"$1\" in\n\
             start|restart) touch '{}' ;;\n\
             stop) rm -f '{}' ;;\n\
             status) [ -f '{}' ] && exit 0 || exit 3 ;;\n\
             esac",
            running.display(),
            running.display(),
            running.display()
        ),
    )?;
    assert_eq!(ctrl.status(INFRA_SERVICE_NAME)?, "inactive");
    ctrl.start(INFRA_SERVICE_NAME)?;
    assert_eq!(ctrl.status(INFRA_SERVICE_NAME)?, "active");
    ctrl.stop(INFRA_SERVICE_NAME)?;
    assert_eq!(ctrl.status(INFRA_SERVICE_NAME)?, "inactive");
    execute_cli(
        ["oneuptime-agent", "uninstall"],
        env,
        ctrl.as_ref(),
        &reg,
        rx,
    )
    .await?;
    assert!(!script.exists());
    let log = fs::read_to_string(&calls)?;
    assert!(
        log.contains("oneuptime-infrastructure-agent defaults"),
        "{log}"
    );
    assert!(
        log.contains("-f oneuptime-infrastructure-agent remove"),
        "{log}"
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn freebsd_and_openbsd_rc_controllers_manage_services_end_to_end() -> TestResult {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir()?;
    let reg = test_registry();
    let (_tx, rx) = watch::channel(true);

    // --- FreeBSD rc.d + sysrc + service ---
    let fbsd_dir = dir.path().join("freebsd");
    let fbsd_rc = fbsd_dir.join("rc.d");
    let fbsd_calls = fbsd_dir.join("calls");
    let fbsd_running = fbsd_dir.join("running");
    let fbsd_service = fbsd_dir.join("service");
    let fbsd_sysrc = fbsd_dir.join("sysrc");
    fs::create_dir_all(&fbsd_dir)?;
    write_recording_script(
        &fbsd_service,
        &fbsd_calls,
        &format!(
            "case \"$2\" in\n\
             start|restart) touch '{}' ;;\n\
             stop) rm -f '{}' ;;\n\
             status) [ -f '{}' ] && exit 0 || exit 1 ;;\n\
             esac",
            fbsd_running.display(),
            fbsd_running.display(),
            fbsd_running.display()
        ),
    )?;
    write_recording_script(&fbsd_sysrc, &fbsd_calls, "exit 0")?;
    let fbsd_env = EnvSource::from_pairs([
        (
            "ONEUPTIME_AGENT_CONFIG_PATH",
            fbsd_dir.join("config.json").display().to_string(),
        ),
        (
            "ONEUPTIME_AGENT_LOG_PATH",
            fbsd_dir.join("agent.log").display().to_string(),
        ),
        (
            "ONEUPTIME_AGENT_FREEBSD_RC_DIR",
            fbsd_rc.display().to_string(),
        ),
        (
            "ONEUPTIME_AGENT_FREEBSD_SERVICE_BIN",
            fbsd_service.display().to_string(),
        ),
        (
            "ONEUPTIME_AGENT_FREEBSD_SYSRC_BIN",
            fbsd_sysrc.display().to_string(),
        ),
    ]);
    let fbsd_ctrl = unix_service_controller(&fbsd_env, "freebsd");
    assert_eq!(fbsd_ctrl.check_supported(), Ok(()));
    execute_cli(
        CONFIGURE,
        fbsd_env.clone(),
        fbsd_ctrl.as_ref(),
        &reg,
        rx.clone(),
    )
    .await?;
    let fbsd_script = fbsd_rc.join("oneuptime_infrastructure_agent");
    assert!(fbsd_script.exists());
    assert_eq!(
        fs::metadata(&fbsd_script)?.permissions().mode() & 0o111,
        0o111
    );
    let fbsd_body = fs::read_to_string(&fbsd_script)?;
    assert!(fbsd_body.contains("# PROVIDE: oneuptime_infrastructure_agent"));
    assert!(fbsd_body.contains(". /etc/rc.subr"));
    assert!(fbsd_body.contains("/usr/sbin/daemon"));
    assert!(fbsd_body.contains("-r -R 120"));
    assert_eq!(fbsd_ctrl.status(INFRA_SERVICE_NAME)?, "inactive");
    fbsd_ctrl.start(INFRA_SERVICE_NAME)?;
    assert_eq!(fbsd_ctrl.status(INFRA_SERVICE_NAME)?, "active");
    fbsd_ctrl.restart(INFRA_SERVICE_NAME)?;
    assert_eq!(fbsd_ctrl.status(INFRA_SERVICE_NAME)?, "active");
    execute_cli(
        ["oneuptime-agent", "uninstall"],
        fbsd_env,
        fbsd_ctrl.as_ref(),
        &reg,
        rx.clone(),
    )
    .await?;
    assert!(!fbsd_script.exists());
    let fbsd_log = fs::read_to_string(&fbsd_calls)?;
    assert!(fbsd_log.contains("oneuptime_infrastructure_agent_enable=YES"));
    assert!(fbsd_log.contains("oneuptime_infrastructure_agent_enable=NO"));

    // --- OpenBSD rc.d + rcctl ---
    let obsd_dir = dir.path().join("openbsd");
    let obsd_rc = obsd_dir.join("rc.d");
    let obsd_calls = obsd_dir.join("calls");
    let obsd_running = obsd_dir.join("running");
    let obsd_rcctl = obsd_dir.join("rcctl");
    fs::create_dir_all(&obsd_dir)?;
    write_recording_script(
        &obsd_rcctl,
        &obsd_calls,
        &format!(
            "case \"$1\" in\n\
             start|restart) touch '{}' ;;\n\
             stop) rm -f '{}' ;;\n\
             check) [ -f '{}' ] && exit 0 || exit 1 ;;\n\
             enable|disable) exit 0 ;;\n\
             esac",
            obsd_running.display(),
            obsd_running.display(),
            obsd_running.display()
        ),
    )?;
    let obsd_env = EnvSource::from_pairs([
        (
            "ONEUPTIME_AGENT_CONFIG_PATH",
            obsd_dir.join("config.json").display().to_string(),
        ),
        (
            "ONEUPTIME_AGENT_LOG_PATH",
            obsd_dir.join("agent.log").display().to_string(),
        ),
        (
            "ONEUPTIME_AGENT_OPENBSD_RC_DIR",
            obsd_rc.display().to_string(),
        ),
        (
            "ONEUPTIME_AGENT_OPENBSD_RCCTL_BIN",
            obsd_rcctl.display().to_string(),
        ),
    ]);
    let obsd_ctrl = unix_service_controller(&obsd_env, "openbsd");
    assert_eq!(obsd_ctrl.check_supported(), Ok(()));
    execute_cli(
        CONFIGURE,
        obsd_env.clone(),
        obsd_ctrl.as_ref(),
        &reg,
        rx.clone(),
    )
    .await?;
    let obsd_script = obsd_rc.join("oneuptime_infrastructure_agent");
    assert!(obsd_script.exists());
    assert_eq!(
        fs::metadata(&obsd_script)?.permissions().mode() & 0o111,
        0o111
    );
    let obsd_body = fs::read_to_string(&obsd_script)?;
    assert!(obsd_body.starts_with("#!/bin/ksh\n"));
    assert!(obsd_body.contains(". /etc/rc.d/rc.subr"));
    assert!(obsd_body.contains("rc_bg=YES"));
    assert_eq!(obsd_ctrl.status(INFRA_SERVICE_NAME)?, "inactive");
    obsd_ctrl.start(INFRA_SERVICE_NAME)?;
    assert_eq!(obsd_ctrl.status(INFRA_SERVICE_NAME)?, "active");
    execute_cli(
        ["oneuptime-agent", "uninstall"],
        obsd_env,
        obsd_ctrl.as_ref(),
        &reg,
        rx,
    )
    .await?;
    assert!(!obsd_script.exists());
    let obsd_log = fs::read_to_string(&obsd_calls)?;
    assert!(obsd_log.contains("enable oneuptime_infrastructure_agent"));
    assert!(obsd_log.contains("disable oneuptime_infrastructure_agent"));
    Ok(())
}

#[test]
fn another_kind_of_system_is_named_by_its_os_release_file_or_its_kind() -> TestResult {
    let dir = tempfile::tempdir()?;
    let env = isolated_linux_env(dir.path(), false)?;
    fs::write(
        dir.path().join("os-release"),
        "NAME=NetBSD\nVERSION=\"10.0\"\nPRETTY_NAME=\"NetBSD 10.0\"\n",
    )?;
    assert_eq!(
        unix_service_controller(&env, "netbsd").check_supported(),
        Err("The OneUptime infrastructure agent cannot run as a service on NetBSD 10.0. The agent runs as a service on Linux (systemd, OpenRC, or SysV), FreeBSD, OpenBSD, macOS, and Windows: see https://oneuptime.com/docs/monitor/server-monitor#supported-systems".to_string())
    );
    fs::remove_file(dir.path().join("os-release"))?;
    assert_eq!(
        unix_service_controller(&env, "netbsd").check_supported(),
        Err("The OneUptime infrastructure agent cannot run as a service on netbsd. The agent runs as a service on Linux (systemd, OpenRC, or SysV), FreeBSD, OpenBSD, macOS, and Windows: see https://oneuptime.com/docs/monitor/server-monitor#supported-systems".to_string())
    );
    assert_eq!(
        unix_service_controller(&env, "linux").check_supported(),
        Err("This system does not run systemd, OpenRC, or SysV init, so the OneUptime infrastructure agent cannot install itself as a service here. The agent runs as a service on Linux (systemd, OpenRC, or SysV), FreeBSD, OpenBSD, macOS, and Windows: see https://oneuptime.com/docs/monitor/server-monitor#supported-systems".to_string())
    );
    // Termux: Android has no os-release file, sets ANDROID_ROOT, and must not pick SysV.
    let sysv_dir = dir.path().join("sysv-ignored-on-android");
    fs::create_dir_all(&sysv_dir)?;
    let mut termux = env.clone();
    termux.set("ANDROID_ROOT", "/system");
    termux.set(
        "ONEUPTIME_AGENT_SYSV_INIT_DIR",
        sysv_dir.display().to_string(),
    );
    assert_eq!(
        unix_service_controller(&termux, "linux").check_supported(),
        Err("This system (Android) does not run systemd, OpenRC, or SysV init, so the OneUptime infrastructure agent cannot install itself as a service here. The agent runs as a service on Linux (systemd, OpenRC, or SysV), FreeBSD, OpenBSD, macOS, and Windows: see https://oneuptime.com/docs/monitor/server-monitor#supported-systems".to_string())
    );
    Ok(())
}

#[test]
fn os_release_name_is_the_pretty_name_or_else_the_name() {
    assert_eq!(
        os_release_name("NAME=\"Alpine Linux\"\nPRETTY_NAME=\"Alpine Linux v3.20\"\n").as_deref(),
        Some("Alpine Linux v3.20")
    );
    assert_eq!(
        os_release_name("ID=void\nNAME='Void Linux'").as_deref(),
        Some("Void Linux")
    );
    assert_eq!(
        os_release_name("PRETTY_NAME=\"\"\nNAME=Gentoo\n").as_deref(),
        Some("Gentoo")
    );
    assert_eq!(os_release_name("# a comment\nID=custom\n"), None);
    assert_eq!(os_release_name(""), None);
}

#[test]
fn the_docs_link_lands_on_the_supported_systems_section() -> TestResult {
    let page = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../packages/App/FeatureSet/Docs/Content/en/monitor/server-monitor.md");
    let text = fs::read_to_string(page)?;
    assert_eq!(
        SUPPORTED_SYSTEMS_DOCS_URL,
        "https://oneuptime.com/docs/monitor/server-monitor#supported-systems"
    );
    assert!(text.lines().any(|line| line == "### Supported systems"));
    Ok(())
}
