//! Coverage tests for `resource_ai/executor.rs` (Proxmox API execution, Swarm worker refusal,
//! Ceph/Podman/VMware/Cloud/XCP-ng/Database dispatch, and the loop's start).

use super::super::agent::run_resource_ai_loop;
use super::super::executor::execute_resource_guarded_command;
use super::super::*;
use crate::ai_agent::jobs::StopRequest;
use crate::framework::CollectorContext;
use crate::health::HealthState;
use crate::test_support::serve_https;
use axum::http::{Method, StatusCode, Uri};
use axum::{Json, Router};
use ou_config::EnvSource;
use std::sync::Arc;
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn mk_guarded(rt: AiResourceType, cmd: &str) -> Result<GuardedCommand, String> {
    let argv = tokenize_resource_command(cmd)?;
    let policy = evaluate_resource_argv(rt, &argv);
    Ok(GuardedCommand {
        resource_type: rt,
        program: argv.first().cloned().unwrap_or_default(),
        args: argv.get(1..).map(<[String]>::to_vec).unwrap_or_default(),
        argv,
        tier: policy.tier,
        display_command: policy.display_command.clone(),
        policy,
        timeout_in_ms: 5_000,
    })
}

/// The task a fake Proxmox VE API makes of a reboot.
const REBOOT_TASK: &str = "UPID:pve1:0001A2B3:0C4D5E6F:65A1B2C3:qmreboot:100:root@pam!agent:";

/// A Proxmox VE API of one cluster, which carries out one reboot and knows no storage.
async fn proxmox_api(method: Method, uri: Uri) -> (StatusCode, Json<Value>) {
    let data = match (method.as_str(), uri.path()) {
        ("GET", "/api2/json/cluster/status") => {
            json!([{ "type": "cluster", "quorate": 1, "name": "pve-prod" }])
        }
        ("GET", "/api2/json/nodes/pve1/tasks") => json!([{ "upid": "UPID:1" }]),
        ("POST", "/api2/json/nodes/pve1/qemu/100/status/reboot") => json!(REBOOT_TASK),
        ("GET", path) if path.contains("/tasks/UPID") => {
            json!({ "status": "stopped", "exitstatus": "OK" })
        }
        _ => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "data": null })),
            )
        }
    };
    (StatusCode::OK, Json(json!({ "data": data })))
}

#[tokio::test]
async fn proxmox_api_executor_and_resource_dispatch_cover_all_branches() -> TestResult {
    let pve_cfg =
        ResourceAiConfig::from_env(&EnvSource::new(), Some(AiResourceType::ProxmoxCluster));
    let token = [
        ("PVE_API_TOKEN_ID", "root@pam!agent"),
        ("PVE_API_TOKEN_SECRET", "tok-sec"),
    ];
    let pve_env = |more: &[(&str, &str)]| EnvSource::from_pairs(token.iter().chain(more).copied());

    // 1. Proxmox API errors: missing PVE_HOST, an address without TLS, bad CA file, denied
    // pvesh command, unreachable node
    let g_get = mk_guarded(
        AiResourceType::ProxmoxCluster,
        "pvesh get /cluster/status --output-format json",
    )?;
    let g_denied = mk_guarded(AiResourceType::ProxmoxCluster, "pvesh delete /nodes/pve1")?;
    for (more, guarded, why) in [
        (vec![], &g_get, "PVE_HOST is not set"),
        (
            vec![("PVE_HOST", "http://127.0.0.1:1")],
            &g_get,
            "is served over HTTPS only",
        ),
        (
            vec![
                ("PVE_HOST", "https://127.0.0.1:8006"),
                ("PVE_CA_FILE", "/nonexistent/pve-ca.pem"),
            ],
            &g_get,
            "/nonexistent/pve-ca.pem",
        ),
        (
            vec![("PVE_HOST", "https://127.0.0.1:1")],
            &g_denied,
            "its pvesh translation refuses",
        ),
        (
            vec![("PVE_HOST", "https://127.0.0.1:1")],
            &g_get,
            "nothing is listening there",
        ),
    ] {
        let refused = crate::proxmox_ai::execute(&pve_cfg, &pve_env(&more), guarded).await;
        let error = refused.error.clone().unwrap_or_default();
        assert_eq!(refused, never_ran(error.clone()));
        assert!(error.contains(why), "{error}");
    }

    // 2. A real HTTPS server: GET as JSON and as text, with query params, a POST whose task is
    // followed, and an HTTP 500 error
    let (port, _) = serve_https(Router::new().fallback(proxmox_api)).await?;
    let host = format!("https://127.0.0.1:{port}");
    let env = pve_env(&[("PVE_HOST", &host), ("PVE_VERIFY_SSL", "false")]);
    for (command, printed) in [
        (
            "pvesh get /cluster/status --output-format json",
            "[{\"name\":\"pve-prod\",\"quorate\":1,\"type\":\"cluster\"}]".to_string(),
        ),
        (
            "pvesh get /cluster/status --output-format text",
            "type     name      quorate\ncluster  pve-prod  1".to_string(),
        ),
        (
            "pvesh get /nodes/pve1/tasks --limit 10 --output-format json-pretty",
            "[\n  {\n    \"upid\": \"UPID:1\"\n  }\n]".to_string(),
        ),
        (
            "pvesh create /nodes/pve1/qemu/100/status/reboot --timeout 30",
            format!("\"{REBOOT_TASK}\"\n\nTask {REBOOT_TASK} finished: OK"),
        ),
    ] {
        let guarded = mk_guarded(AiResourceType::ProxmoxCluster, command)?;
        let done = crate::proxmox_ai::execute(&pve_cfg, &env, &guarded).await;
        assert!(done.success, "{command}: {done:?}");
        assert_eq!(done.stdout, printed, "{command}");
    }
    let g_err = mk_guarded(
        AiResourceType::ProxmoxCluster,
        "pvesh get /nodes/pve1/storage --output-format json",
    )?;
    let r_err = crate::proxmox_ai::execute(&pve_cfg, &env, &g_err).await;
    assert_eq!((r_err.success, r_err.exit_code), (false, 1));

    // 3. Dispatch branches in execute_resource_guarded_command
    let cfg = ResourceAiConfig::from_env(&EnvSource::new(), Some(AiResourceType::Host));

    // Swarm worker node write refusal
    let swarm_env = EnvSource::from_pairs([("DOCKER_SWARM_ROLE", "worker")]);
    let mut g_swarm = mk_guarded(
        AiResourceType::DockerSwarmCluster,
        "docker service update --force web",
    )?;
    g_swarm.tier = ResourceCommandTier::SafeWrite;
    let r_swarm = execute_resource_guarded_command(
        &cfg,
        &swarm_env,
        &g_swarm,
        Some("echo"),
        &StopRequest::never(),
    )
    .await;
    assert!(!r_swarm.success);
    assert!(r_swarm
        .error
        .as_deref()
        .unwrap_or_default()
        .contains("worker node"));

    // CephCluster with CEPH_CONF / CEPH_KEYRING / CEPH_CLIENT_ID
    let ceph_dir = tempfile::tempdir()?;
    let ceph_files = crate::ceph_ai::tests::settings_in(ceph_dir.path())?;
    let [(_, ceph_conf), (_, ceph_keyring)] = ceph_files.clone();
    let ceph_client = ("CEPH_CLIENT_ID", "reader".to_string());
    let ceph_env = EnvSource::from_pairs(ceph_files.into_iter().chain([ceph_client]));
    let g_ceph = mk_guarded(AiResourceType::CephCluster, "ceph status")?;
    let r_ceph = execute_resource_guarded_command(
        &cfg,
        &ceph_env,
        &g_ceph,
        Some("echo"),
        &StopRequest::never(),
    )
    .await;
    assert!(r_ceph.success, "{r_ceph:?}");
    let ran = format!(
        "--conf {ceph_conf} --keyring {ceph_keyring} --id reader --connect-timeout 2 status\n"
    );
    assert_eq!(r_ceph.stdout, ran);

    // PodmanHost with PODMAN_HOST and DOCKER_API_VERSION
    let podman_env = EnvSource::from_pairs([
        ("PODMAN_HOST", "unix:///tmp/podman.sock"),
        ("DOCKER_API_VERSION", "1.43"),
    ]);
    let g_pod = mk_guarded(AiResourceType::PodmanHost, "docker ps")?;
    let r_pod = execute_resource_guarded_command(
        &cfg,
        &podman_env,
        &g_pod,
        Some("echo"),
        &StopRequest::never(),
    )
    .await;
    assert!(r_pod.success, "{r_pod:?}");

    // VMwareVCenter with missing config -> clean refusal
    let g_vc = mk_guarded(AiResourceType::VMwareVCenter, "govc about")?;
    let r_vc = execute_resource_guarded_command(
        &cfg,
        &EnvSource::new(),
        &g_vc,
        Some("echo"),
        &StopRequest::never(),
    )
    .await;
    assert!(!r_vc.success);

    // Non-CLI program_override path (ProxmoxCluster with echo)
    let r_override = execute_resource_guarded_command(
        &cfg,
        &EnvSource::new(),
        &g_get,
        Some("echo"),
        &StopRequest::never(),
    )
    .await;
    assert!(r_override.success, "{r_override:?}");
    Ok(())
}

#[tokio::test]
async fn resource_ai_loop_startup_errors_register_backoff_and_all_dispatch_arms() -> TestResult {
    // 1. Dispatch arms for DatabaseServer, XcpNgPool, OpenStackCloud, AwsAccount (missing env -> clean refusal)
    let empty_env = EnvSource::new();
    for (rt, cmd) in [
        (AiResourceType::DatabaseServer, "db ping"),
        (AiResourceType::XcpNgPool, "xo-cli rest get vms"),
        (AiResourceType::OpenStackCloud, "openstack server list"),
        (AiResourceType::AwsAccount, "cloud whoami"),
    ] {
        let cfg = ResourceAiConfig::from_env(&empty_env, Some(rt));
        let g = mk_guarded(rt, cmd)?;
        let res =
            execute_resource_guarded_command(&cfg, &empty_env, &g, None, &StopRequest::never())
                .await;
        assert!(!res.success, "{rt:?}: {res:?}");
    }

    // 2. `run_resource_ai_loop` with missing ingestion key ends once it is told to
    let (_tx1, rx1) = tokio::sync::watch::channel(true);
    let env_nokey = EnvSource::new();
    let cfg_nokey = ResourceAiConfig::from_env(&env_nokey, Some(AiResourceType::Host));
    let rt_cfg1 = crate::config::AgentRuntimeConfig::from_env(
        vec![crate::config::CollectorKind::ResourceAi],
        &env_nokey,
    )?;
    let ctx_nokey = CollectorContext {
        config: Arc::new(rt_cfg1),
        env: Arc::new(env_nokey),
        otlp: Arc::new(crate::otlp::OtlpExporter::new(
            crate::otlp::OtlpExporterConfig::new("http://127.0.0.1:1", "k"),
        )?),
        health: Arc::new(HealthState::new("res-ai")),
        http: reqwest::Client::new(),
    };
    run_resource_ai_loop("res-ai", cfg_nokey, ctx_nokey, rx1).await?;

    // 3. `run_resource_ai_loop` with unreachable server enters registration backoff and exits cleanly on shutdown
    let (tx2, rx2) = tokio::sync::watch::channel(false);
    let env_backoff = EnvSource::from_pairs([
        ("ONEUPTIME_URL", "http://127.0.0.1:1"),
        ("ONEUPTIME_INGESTION_KEY", "test-key"),
        ("AI_AGENT_RESOURCE_TYPE", "Host"),
        ("AI_AGENT_RESOURCE_IDENTIFIER", "srv-1"),
        ("AI_AGENT_POLL_INTERVAL_SECONDS", "1"),
    ]);
    let mut cfg_backoff = ResourceAiConfig::from_env(&env_backoff, Some(AiResourceType::Host));
    cfg_backoff.resource_identifier = "srv-1".to_string();
    cfg_backoff.poll_interval = Duration::from_millis(20);
    let rt_cfg2 = crate::config::AgentRuntimeConfig::from_env(
        vec![crate::config::CollectorKind::ResourceAi],
        &env_backoff,
    )?;
    let ctx_backoff = CollectorContext {
        config: Arc::new(rt_cfg2),
        env: Arc::new(env_backoff),
        otlp: Arc::new(crate::otlp::OtlpExporter::new(
            crate::otlp::OtlpExporterConfig::new("http://127.0.0.1:1", "k"),
        )?),
        health: Arc::new(HealthState::new("res-ai")),
        http: reqwest::Client::new(),
    };
    let handle =
        tokio::spawn(
            async move { run_resource_ai_loop("res-ai", cfg_backoff, ctx_backoff, rx2).await },
        );
    tokio::time::sleep(Duration::from_millis(80)).await;
    let _ = tx2.send(true);
    let res = tokio::time::timeout(Duration::from_secs(3), handle).await??;
    assert!(res.is_ok(), "{res:?}");

    Ok(())
}
