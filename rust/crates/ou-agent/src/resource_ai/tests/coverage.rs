//! Coverage tests for `resource_ai/executor.rs` (Proxmox API execution, Swarm worker refusal,
//! Ceph/Podman/VMware/Cloud/XCP-ng/Database dispatch, job lease stop cancellation, and RecentJobs).

use super::super::executor::{
    execute_proxmox_api_command, execute_resource_guarded_command,
    handle_resource_command_job_with_env, run_resource_ai_loop, RecentJobs,
    ResourceCommandJobOptions,
};
use super::super::*;
use crate::framework::CollectorContext;
use crate::health::HealthState;
use axum::routing::post;
use axum::{Json, Router};
use ou_config::EnvSource;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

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

#[tokio::test]
async fn proxmox_api_executor_and_resource_dispatch_cover_all_branches() -> TestResult {
    // 1. Proxmox API errors: missing PVE_HOST, bad CA file, denied pvesh command, --output-format text, unreachable node
    let g_get = mk_guarded(
        AiResourceType::ProxmoxCluster,
        "pvesh get /cluster/status --output-format json",
    )?;
    let r_nohost = execute_proxmox_api_command(&EnvSource::new(), &g_get).await;
    assert!(!r_nohost.success);
    assert!(r_nohost
        .error
        .as_deref()
        .unwrap_or_default()
        .contains("PVE_HOST"));

    let r_badca = execute_proxmox_api_command(
        &EnvSource::from_pairs([
            ("PVE_HOST", "https://127.0.0.1:8006"),
            ("PVE_VERIFY_SSL", "true"),
            ("PVE_CA_FILE", "/nonexistent/pve-ca.pem"),
        ]),
        &g_get,
    )
    .await;
    assert!(!r_badca.success);

    let g_denied = mk_guarded(AiResourceType::ProxmoxCluster, "pvesh delete /nodes/pve1")?;
    let r_denied = execute_proxmox_api_command(
        &EnvSource::from_pairs([("PVE_HOST", "https://127.0.0.1:1")]),
        &g_denied,
    )
    .await;
    assert!(!r_denied.success);

    let g_text = mk_guarded(
        AiResourceType::ProxmoxCluster,
        "pvesh get /cluster/status --output-format text",
    )?;
    let r_text = execute_proxmox_api_command(
        &EnvSource::from_pairs([("PVE_HOST", "https://127.0.0.1:1")]),
        &g_text,
    )
    .await;
    assert!(!r_text.success);
    assert!(r_text
        .error
        .as_deref()
        .unwrap_or_default()
        .contains("--output-format text"));

    let r_unreach = execute_proxmox_api_command(
        &EnvSource::from_pairs([("PVE_HOST", "http://127.0.0.1:1")]),
        &g_get,
    )
    .await;
    assert!(!r_unreach.success);
    assert!(r_unreach.error.is_some());

    // 2. Real mock Proxmox HTTP server: quorate GET with query params, POST form, and HTTP 500 error
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let pve_srv = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 8192];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first = req.lines().next().unwrap_or_default();
                let (status, body) = if first.contains("/api2/json/cluster/status") {
                    (
                        200,
                        r#"{"data":[{"type":"cluster","quorate":1,"name":"pve-prod"}]}"#,
                    )
                } else if first.contains("/api2/json/nodes/pve1/qemu/100/status/reboot") {
                    (200, r#"{"data":"UPID:pve1:reboot"}"#)
                } else if first.contains("/api2/json/nodes/pve1/tasks") {
                    (200, r#"{"data":[{"upid":"UPID:1"}]}"#)
                } else {
                    (500, r#"{"data":null,"message":"pve error"}"#)
                };
                let wire = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(wire.as_bytes()).await;
            });
        }
    });
    let pve_env = EnvSource::from_pairs([
        ("PVE_HOST", format!("http://{addr}").as_str()),
        ("PVE_API_TOKEN_ID", "root@pam!agent"),
        ("PVE_API_TOKEN_SECRET", "tok-sec"),
    ]);
    let r_get = execute_proxmox_api_command(&pve_env, &g_get).await;
    assert!(r_get.success, "{r_get:?}");
    assert!(r_get.stdout.contains("pve-prod"));

    let g_tasks = mk_guarded(
        AiResourceType::ProxmoxCluster,
        "pvesh get /nodes/pve1/tasks --limit 10 --output-format json-pretty",
    )?;
    let r_tasks = execute_proxmox_api_command(&pve_env, &g_tasks).await;
    assert!(r_tasks.success, "{r_tasks:?}");
    assert!(r_tasks.stdout.contains("UPID:1"));

    let g_post = mk_guarded(
        AiResourceType::ProxmoxCluster,
        "pvesh create /nodes/pve1/qemu/100/status/reboot --timeout 30",
    )?;
    let r_post = execute_proxmox_api_command(&pve_env, &g_post).await;
    assert!(r_post.success, "{r_post:?}");
    assert!(r_post.stdout.contains("UPID:pve1:reboot"));

    let g_err = mk_guarded(
        AiResourceType::ProxmoxCluster,
        "pvesh get /nodes/pve1/storage --output-format json",
    )?;
    let r_err = execute_proxmox_api_command(&pve_env, &g_err).await;
    assert!(!r_err.success);
    pve_srv.abort();

    // 3. Dispatch branches in execute_resource_guarded_command
    let cfg = ResourceAiConfig::from_env(&EnvSource::new(), Some(AiResourceType::Host));

    // Swarm worker node write refusal
    let swarm_env = EnvSource::from_pairs([("DOCKER_SWARM_ROLE", "worker")]);
    let mut g_swarm = mk_guarded(
        AiResourceType::DockerSwarmCluster,
        "docker service update --force web",
    )?;
    g_swarm.tier = ResourceCommandTier::SafeWrite;
    let r_swarm = execute_resource_guarded_command(&cfg, &swarm_env, &g_swarm, Some("echo")).await;
    assert!(!r_swarm.success);
    assert!(r_swarm
        .error
        .as_deref()
        .unwrap_or_default()
        .contains("worker node"));

    // CephCluster with CEPH_CONF / CEPH_KEYRING / CEPH_CLIENT_ID
    let ceph_env = EnvSource::from_pairs([
        ("CEPH_CONF", "/etc/ceph/ceph.conf"),
        ("CEPH_KEYRING", "/etc/ceph/keyring"),
        ("CEPH_CLIENT_ID", "admin"),
    ]);
    let g_ceph = mk_guarded(AiResourceType::CephCluster, "ceph status")?;
    let r_ceph = execute_resource_guarded_command(&cfg, &ceph_env, &g_ceph, Some("echo")).await;
    assert!(r_ceph.success, "{r_ceph:?}");
    assert!(r_ceph.stdout.contains("--conf /etc/ceph/ceph.conf"));
    assert!(r_ceph.stdout.contains("--keyring /etc/ceph/keyring"));
    assert!(r_ceph.stdout.contains("--id admin"));

    // PodmanHost with PODMAN_HOST and DOCKER_API_VERSION
    let podman_env = EnvSource::from_pairs([
        ("PODMAN_HOST", "unix:///tmp/podman.sock"),
        ("DOCKER_API_VERSION", "1.43"),
    ]);
    let g_pod = mk_guarded(AiResourceType::PodmanHost, "docker ps")?;
    let r_pod = execute_resource_guarded_command(&cfg, &podman_env, &g_pod, Some("echo")).await;
    assert!(r_pod.success, "{r_pod:?}");

    // VMwareVCenter with missing config -> clean refusal
    let g_vc = mk_guarded(AiResourceType::VMwareVCenter, "govc about")?;
    let r_vc = execute_resource_guarded_command(&cfg, &EnvSource::new(), &g_vc, Some("echo")).await;
    assert!(!r_vc.success);

    // Non-CLI program_override path (ProxmoxCluster with echo)
    let r_override =
        execute_resource_guarded_command(&cfg, &EnvSource::new(), &g_get, Some("echo")).await;
    assert!(r_override.success, "{r_override:?}");

    // RecentJobs deduplication & cap reset
    let mut recent = RecentJobs::new(2);
    assert!(recent.first_seen("j1"));
    assert!(!recent.first_seen("j1"));
    assert!(recent.first_seen("j2"));
    assert!(recent.first_seen("j3")); // triggers clear because len > 2
    assert!(recent.first_seen("j1"));
    Ok(())
}

#[tokio::test]
async fn handle_resource_command_job_stops_before_and_during_execution() -> TestResult {
    let hb_calls = Arc::new(AtomicUsize::new(0));
    let hc = Arc::clone(&hb_calls);
    let stop_on_first = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let sof = Arc::clone(&stop_on_first);

    let app = Router::new()
        .route(
            "/resource-ai-agent-ingest/job/{id}/heartbeat",
            post(move || {
                let hc = Arc::clone(&hc);
                let sof = Arc::clone(&sof);
                async move {
                    let n = hc.fetch_add(1, Ordering::SeqCst);
                    let stop = if sof.load(Ordering::SeqCst) {
                        true
                    } else {
                        n >= 1
                    };
                    Json(json!({"stop": stop}))
                }
            }),
        )
        .route(
            "/resource-ai-agent-ingest/job/{id}/result",
            post(|| async { Json(json!({"ok": true})) }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let env = EnvSource::from_pairs([
        ("ONEUPTIME_URL", format!("http://{addr}").as_str()),
        ("ONEUPTIME_INGESTION_KEY", "test-key"),
        ("AI_AGENT_RESOURCE_TYPE", "Host"),
        ("AI_AGENT_RESOURCE_IDENTIFIER", "srv-1"),
    ]);
    let mut cfg = ResourceAiConfig::from_env(&env, Some(AiResourceType::Host));
    cfg.resource_identifier = "srv-1".to_string();
    let client = ResourceAiIngestClient::new(
        &cfg.oneuptime_url,
        &cfg.ingestion_key,
        reqwest::Client::new(),
    );
    let job = ResourceCommandJob {
        job_id: "job-stop-1".to_string(),
        origin: "AiInvestigation".to_string(),
        payload: json!({
            "resourceType": "Host",
            "resourceId": "r1",
            "resourceIdentifier": "srv-1",
            "program": "uname",
            "args": ["-a"],
            "tier": "Read"
        }),
        timeout_in_ms: Some(5_000),
    };

    // 1. Stopped BEFORE execution
    let out1 = handle_resource_command_job_with_env(
        &cfg,
        &env,
        &client,
        &job,
        ResourceCommandJobOptions {
            agent_resource_id: Some("r1"),
            executor_protected_targets: &[],
            program_override: Some("echo"),
            job_heartbeat_interval: Duration::from_millis(50),
        },
    )
    .await?;
    assert!(!out1.success);
    assert!(out1
        .error
        .as_deref()
        .unwrap_or_default()
        .contains("stopped by OneUptime before execution"));

    // 2. Stopped DURING execution by periodic heartbeat tick
    hb_calls.store(0, Ordering::SeqCst);
    stop_on_first.store(false, Ordering::SeqCst);
    let tmp_dir = tempfile::tempdir()?;
    let sleeper = tmp_dir.path().join("slow-cmd.sh");
    std::fs::write(&sleeper, "#!/bin/sh\nsleep 5\n")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&sleeper, std::fs::Permissions::from_mode(0o755))?;
    }
    let sleeper_str = sleeper.display().to_string();
    let slow_job = ResourceCommandJob {
        job_id: "job-stop-2".to_string(),
        origin: "AiInvestigation".to_string(),
        payload: json!({
            "resourceType": "Host",
            "resourceId": "r1",
            "resourceIdentifier": "srv-1",
            "program": "uname",
            "args": ["-a"],
            "tier": "Read"
        }),
        timeout_in_ms: Some(5_000),
    };
    let out2 = handle_resource_command_job_with_env(
        &cfg,
        &env,
        &client,
        &slow_job,
        ResourceCommandJobOptions {
            agent_resource_id: Some("r1"),
            executor_protected_targets: &[],
            program_override: Some(sleeper_str.as_str()),
            job_heartbeat_interval: Duration::from_millis(40),
        },
    )
    .await?;
    assert!(!out2.success);
    assert!(out2
        .error
        .as_deref()
        .unwrap_or_default()
        .contains("stopped by OneUptime"));

    srv.abort();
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
        let res = execute_resource_guarded_command(&cfg, &empty_env, &g, None).await;
        assert!(!res.success, "{rt:?}: {res:?}");
    }

    // 2. `run_resource_ai_loop` with missing ingestion key returns Err immediately
    let (_tx1, rx1) = tokio::sync::watch::channel(false);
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
    let err = run_resource_ai_loop("res-ai", cfg_nokey, ctx_nokey, rx1).await;
    assert!(err.is_err());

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
