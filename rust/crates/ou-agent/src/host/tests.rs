use super::*;
use crate::config::{AgentRuntimeConfig, CollectorKind};
use crate::health::HealthState;
use crate::otlp::{OtlpExporter, OtlpExporterConfig};
use crate::test_support::{joined, LogCapture};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Uri};
use axum::routing::{get, post};
use axum::Router;
use base64::Engine as _;
use flate2::read::GzDecoder;
use ou_config::EnvSource;
use ou_http_kit::testing::CalledServer;
use serde_json::Value;
use std::future::IntoFuture;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Parses `/proc/mounts`, filtering out always-full and pseudo/network filesystems and deduplicating mountpoints.
fn parse_proc_mounts(content: &str) -> Vec<MountEntry> {
    parse_proc_mounts_with_filesystems(content, None)
}

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Serves `app` on an ephemeral local port and returns its base URL.
async fn serve(app: Router) -> std::io::Result<String> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(axum::serve(listener, app).into_future());
    Ok(format!("http://{addr}"))
}

/// Decodes a gzip-compressed JSON request body (`Null` when it is not one).
fn gunzip_json(body: &[u8]) -> Value {
    let mut raw = Vec::new();
    let _ = GzDecoder::new(body).read_to_end(&mut raw);
    serde_json::from_slice(&raw).unwrap_or_default()
}

/// Polls `done` every 10 ms until it holds, for at most 10 s.
async fn wait_until(done: impl Fn() -> bool) -> Result<(), tokio::time::error::Elapsed> {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
}

/// What the fake server-monitor API saw.
#[derive(Default)]
struct FakeServerMonitor {
    verify_versions: Vec<Option<String>>,
    reports: Vec<Value>,
    report_versions: Vec<Option<String>>,
    /// The paths of requests with a key it does not know.
    refused: Vec<String>,
}

type SharedFake = Arc<Mutex<FakeServerMonitor>>;

fn agent_version_of(headers: &HeaderMap) -> Option<String> {
    headers
        .get(AGENT_VERSION_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

/// A server-monitor API that knows only `valid-key`: verification answers
/// `verify_status` (watching `systemd`, `Retry-After: 15`), ingest answers
/// `ingest_status` (`Retry-After: 7`). Other keys get 404.
async fn start_server_monitor(
    verify_status: StatusCode,
    ingest_status: StatusCode,
) -> Result<(String, SharedFake), Box<dyn std::error::Error>> {
    let state = SharedFake::default();
    let app = Router::new()
        .route(
            "/server-monitor/secret-key/verify/valid-key",
            get(
                move |State(st): State<SharedFake>, headers: HeaderMap| async move {
                    st.lock().verify_versions.push(agent_version_of(&headers));
                    (
                        verify_status,
                        [("retry-after", "15")],
                        r#"{"watchedProcesses":{"names":["systemd"],"commands":[],"pids":[]}}"#,
                    )
                },
            ),
        )
        .route(
            "/server-monitor/response/ingest/valid-key",
            post(
                move |State(st): State<SharedFake>, headers: HeaderMap, body: Bytes| async move {
                    let mut seen = st.lock();
                    seen.report_versions.push(agent_version_of(&headers));
                    seen.reports.push(gunzip_json(&body));
                    (ingest_status, [("retry-after", "7")])
                },
            ),
        )
        .fallback(|State(st): State<SharedFake>, uri: Uri| async move {
            st.lock().refused.push(uri.path().to_string());
            StatusCode::NOT_FOUND
        })
        .with_state(Arc::clone(&state));
    Ok((serve(app).await?, state))
}

fn host_ctx(env: EnvSource) -> Result<CollectorContext, Box<dyn std::error::Error>> {
    let config = AgentRuntimeConfig::from_env(vec![CollectorKind::Host], &env)?;
    Ok(CollectorContext {
        config: Arc::new(config),
        env: Arc::new(env),
        otlp: Arc::new(OtlpExporter::new(OtlpExporterConfig::new(
            "http://127.0.0.1:1",
            "tok",
        ))?),
        health: Arc::new(HealthState::new("test")),
        http: build_http_client(None, Duration::from_secs(5), true)?,
    })
}

/// A firewall in front of OneUptime, and its access log, know the agent by this name.
#[tokio::test]
async fn every_request_to_oneuptime_names_the_agent_and_its_version() -> TestResult {
    let oneuptime = CalledServer::answering("{}").await?;
    let telemetry = OtlpExporter::new(OtlpExporterConfig::new(oneuptime.url(), "tok"))?;
    let metrics = serde_json::json!({ "resourceMetrics": [] });
    telemetry.export_metrics(&metrics, 1).await?;

    // The version is the one of this process, as the agent reports it.
    let dir = tempdir()?;
    let no_file = dir.path().join("config.json");
    let mut env = EnvSource::from_process_env()?;
    env.set("ONEUPTIME_AGENT_CONFIG_PATH", no_file.to_string_lossy());
    env.set("ONEUPTIME_SECRET_KEY", "valid-key");
    env.set("ONEUPTIME_URL", oneuptime.url());
    let ctx = host_ctx(env)?;
    let name = format!("OneUptime-Agent/{}", ctx.config.agent_version);
    let often = Duration::from_millis(20);
    let agent = HostCollector::with_intervals(often, Duration::from_secs(60), Duration::ZERO);
    let (stop, stopped) = watch::channel(false);
    let running = tokio::spawn(async move { agent.run(ctx, stopped).await });
    wait_until(|| oneuptime.callers().len() >= 3).await?;
    stop.send(true)?;
    joined(running).await??;
    assert_eq!(
        oneuptime.callers()[..3],
        [
            format!("POST /otlp/v1/metrics {name}"),
            format!("GET /server-monitor/secret-key/verify/valid-key {name}"),
            format!("POST /server-monitor/response/ingest/valid-key {name}"),
        ]
    );
    Ok(())
}

#[test]
fn proc_parsers_match_linux_formats_and_virtual_interface_filters() -> Result<(), &'static str> {
    assert!(is_virtual_interface("lo"));
    assert!(is_virtual_interface("lo0"));
    assert!(is_virtual_interface("cbr0"));
    assert!(is_virtual_interface("0123456789abcde"));
    assert!(is_virtual_interface("veth1234"));
    assert!(is_virtual_interface("docker0"));
    assert!(is_virtual_interface("br-abc"));
    assert!(is_virtual_interface("podman0"));
    assert!(is_virtual_interface("cali1234"));
    assert!(is_virtual_interface("cilium_host"));
    assert!(is_virtual_interface("virbr0"));
    assert!(!is_virtual_interface("eth0"));
    assert!(!is_virtual_interface("ens3"));
    assert!(!is_virtual_interface("enp0s3"));

    assert!(is_always_full_filesystem("squashfs"));
    assert!(is_always_full_filesystem("iso9660"));
    assert!(is_always_full_filesystem("procfs"));
    assert!(!is_always_full_filesystem("ext4"));

    let stat1 = "cpu  100 10 50 800 20 5 10 5\ncpu0 50 5 25 400 10 2 5 3\ncpu1 50 5 25 400 10 3 5 2\nbtime 1700000000\n";
    let stat2 = "cpu  150 10 70 850 30 5 10 5\ncpu0 80 5 35 420 15 2 5 3\ncpu1 70 5 35 430 15 3 5 2\nbtime 1700000000\n";
    let p = parse_proc_stat_system(stat1).ok_or("first /proc/stat parses")?;
    let c = parse_proc_stat_system(stat2).ok_or("second /proc/stat parses")?;
    assert_eq!(c.boot_time, 1_700_000_000);
    let cpu = compute_cpu_metrics(&p, &c);
    assert_eq!(cpu.cores, 2);
    assert!(cpu.percent_used > 40.0 && cpu.percent_used < 60.0);
    assert_eq!(cpu.per_core_percent.len(), 2);

    let mem_raw = "MemTotal: 1000000 kB\nMemFree: 200000 kB\nMemAvailable: 400000 kB\nBuffers: 50000 kB\nCached: 150000 kB\nSwapTotal: 500000 kB\nSwapFree: 400000 kB\n";
    let m = parse_proc_meminfo(mem_raw).ok_or("meminfo parses")?;
    assert_eq!(m.total, 1_000_000 * 1024);
    assert_eq!(m.used, 600_000 * 1024);
    assert!((m.percent_used - 60.0).abs() < 0.01);
    assert!((m.swap_percent_used - 20.0).abs() < 0.01);

    let load = parse_proc_loadavg("1.25 0.90 0.55 2/412 12345");
    assert_eq!(
        load,
        Some(LoadMetrics {
            load1: 1.25,
            load5: 0.90,
            load15: 0.55
        })
    );
    assert_eq!(parse_proc_uptime("12345.67 999.12"), Some(12345));

    let net_dev = "Inter-|   Receive\n face |bytes packets errs drop fifo frame compressed multicast|bytes packets errs drop fifo colls carrier compressed\n  lo: 100 1 0 0 0 0 0 0 100 1 0 0 0 0 0 0\n  veth99: 200 2 0 0 0 0 0 0 200 2 0 0 0 0 0 0\n  eth0: 1000 10 1 2 0 0 0 0 2000 20 3 4 0 0 0 0\n";
    let net = parse_proc_net_dev(net_dev);
    assert_eq!(net.interfaces.len(), 1);
    assert_eq!(net.interfaces[0].interface_name, "eth0");
    assert_eq!(net.total_bytes_received, 1000);
    assert_eq!(net.total_bytes_sent, 2000);

    let sockstat =
        "sockets: used 120\nTCP: inuse 15 orphan 0 tw 2 alloc 20 mem 3\nUDP: inuse 4 mem 1\n";
    let sockstat6 = "TCP6: inuse 3\nUDP6: inuse 2\n";
    let snmp = "Tcp: RtoAlgorithm RtoMin CurrEstab PassiveOpens\nTcp: 1 200 11 5\n";
    assert_eq!(
        parse_proc_socket_counts(sockstat, sockstat6, snmp),
        Some((24, 11))
    );

    let mounts =
        "/dev/sda1 / ext4 rw 0 0\n/dev/loop0 /snap/core squashfs ro 0 0\nproc /proc proc rw 0 0\n";
    let parsed_mounts = parse_proc_mounts(mounts);
    assert_eq!(parsed_mounts.len(), 1);
    assert_eq!(parsed_mounts[0].mountpoint, "/");

    let diskstats = "   8 1 sda1 100 0 200 10 50 0 400 20 0 300 30\n";
    let dmap = parse_proc_diskstats(diskstats);
    let d = lookup_disk_io(&dmap, "/dev/sda1").ok_or("sda1 has counters")?;
    assert_eq!(d.read_count, 100);
    assert_eq!(d.read_bytes, 200 * 512);
    assert_eq!(d.write_bytes, 400 * 512);
    assert_eq!(d.io_time_ms, 300);

    let (total, free, used, pu, pf) =
        parse_statfs_line("4096 1000 400 300").ok_or("statfs line parses")?;
    assert_eq!(total, 4096 * 1000);
    assert_eq!(free, 4096 * 300);
    assert_eq!(used, 4096 * 600);
    assert!((pu - (600.0 / 900.0 * 100.0)).abs() < 0.01);
    assert!((pu + pf - 100.0).abs() < 0.01);

    // Process stat with spaces & parens in comm
    let ps = parse_proc_pid_stat(
        "42 (my (app) worker) S 1 42 42 0 -1 4194304 10 0 0 0 120 30 0 0 20 0 4 0 500 10000 250 18446744073709551615",
    )
    .ok_or("pid stat parses")?;
    assert_eq!(ps.comm, "my (app) worker");
    assert_eq!(ps.user_ticks, 120);
    assert_eq!(ps.system_ticks, 30);
    assert_eq!(ps.threads, 4);
    assert_eq!(ps.start_ticks, 500);
    assert_eq!(ps.resident_pages, 250);
    assert_eq!(
        parse_proc_status_uid("Name:\tapp\nUid:\t1000\t1000\t1000\t1000\n"),
        Some(1000)
    );
    assert_eq!(
        parse_etc_passwd(
            "root:x:0:0:root:/root:/bin/bash\nubuntu:x:1000:1000::/home/ubuntu:/bin/bash\n"
        )
        .get(&1000)
        .map(String::as_str),
        Some("ubuntu")
    );
    assert_eq!(
        parse_os_release("ID=ubuntu\nID_LIKE=debian\nVERSION_ID=\"24.04\"\n"),
        (
            "ubuntu".to_string(),
            "debian".to_string(),
            "24.04".to_string()
        )
    );
    assert_eq!(truncate_utf8_bytes("hello🚀world", 7), "hello");
    Ok(())
}

#[test]
fn watched_processes_normalization_and_selection_cap_work() {
    let mut names = vec![" Nginx ".to_string(), "nginx".to_string(), "".to_string()];
    names.push("x".repeat(MAX_WATCHED_VALUE_BYTES + 1));
    for i in 0..60 {
        names.push(format!("svc-{i}"));
    }
    let norm = normalize_watched_processes(&WatchedProcesses {
        names,
        commands: vec![" /usr/bin/redis-server ".to_string()],
        pids: vec!["999".to_string()],
    });
    assert_eq!(norm.names.len(), MAX_WATCHED_VALUES_PER_KIND);
    assert_eq!(norm.names[0], "nginx");

    let procs: Vec<ServerProcess> = (1..=5)
        .map(|pid| ServerProcess {
            pid,
            name: format!("p{pid}"),
            command: format!("/bin/p{pid}"),
            cpu_percent: (10 - pid) as f64,
            ..ServerProcess::default()
        })
        .collect();
    let watch = WatchedProcesses {
        names: vec!["p5".to_string()],
        commands: vec!["/bin/p4".to_string()],
        pids: vec!["1".to_string()],
    };
    let picked = select_top_and_watched_processes(procs, Some(&watch), 2);
    assert_eq!(picked.len(), 4);
    assert_eq!(picked[0].pid, 1);
    assert_eq!(picked[1].pid, 2);
    assert_eq!(picked[2].pid, 4);
    assert_eq!(picked[3].pid, 5);
}

#[test]
fn backoff_and_key_retry_schedules_are_bounded() {
    assert_eq!(next_key_verification_retry(None), Duration::from_secs(5));
    assert_eq!(
        next_key_verification_retry(Some(Duration::from_secs(5))),
        Duration::from_secs(10)
    );
    assert_eq!(
        next_key_verification_retry(Some(Duration::from_secs(40))),
        Duration::from_secs(60)
    );
    assert_eq!(
        next_key_verification_retry(Some(Duration::from_secs(60))),
        Duration::from_secs(60)
    );

    let now = Utc::now();
    let mut b = IngestBackoff::default();
    assert!(!b.should_skip(now));
    let d_transient = b.record_failure(
        Some(StatusCode::TOO_MANY_REQUESTS),
        Some(Duration::from_secs(12)),
        now,
    );
    assert!(d_transient >= Duration::from_secs(12) && d_transient <= Duration::from_secs(15));
    assert!(b.should_skip(now + chrono::Duration::seconds(1)));

    let d_client = b.record_failure(Some(StatusCode::UNAUTHORIZED), None, now);
    assert!(d_client >= Duration::from_secs(30) && d_client <= Duration::from_secs(1800));
    b.record_success();
    assert!(!b.should_skip(now));
}

/// While OneUptime is away the agent asks again within its longest pause, however long that takes
/// and whatever a proxy in between answers, and not at the same moment as all the others (#18698).
#[test]
fn the_pause_while_oneuptime_is_away_stays_short() {
    let now = Utc::now();
    for (status, asked) in [
        (None, None),
        (Some(StatusCode::BAD_GATEWAY), None),
        (Some(StatusCode::SERVICE_UNAVAILABLE), Some(3_600)),
        (Some(StatusCode::TOO_MANY_REQUESTS), Some(300)),
        (Some(StatusCode::NOT_FOUND), None),
    ] {
        let mut backoff = IngestBackoff::default();
        let asked = asked.map(Duration::from_secs);
        let pauses: Vec<Duration> = (0..200)
            .map(|_| backoff.record_failure(status, asked, now))
            .collect();
        let grown = &pauses[2..];
        assert!(
            grown
                .iter()
                .all(|pause| (Duration::from_secs(48)..=LONGEST_PAUSE).contains(pause)),
            "{status:?}: {grown:?}"
        );
        let moments: HashSet<Duration> = grown.iter().copied().collect();
        assert!(moments.len() > 20, "{status:?}: {grown:?}");
    }

    // What OneUptime itself refuses is asked less and less often.
    let mut backoff = IngestBackoff::default();
    let mut pause = Duration::ZERO;
    for _ in 0..10 {
        pause = backoff.record_failure(Some(StatusCode::BAD_REQUEST), None, now);
    }
    assert!(pause >= Duration::from_secs(1_440), "{pause:?}");
}

#[tokio::test]
async fn host_collector_verifies_key_and_ships_gzipped_report() -> TestResult {
    let (base_url, state) = start_server_monitor(StatusCode::OK, StatusCode::OK).await?;

    // An unknown key is refused immediately.
    let client = build_http_client(None, Duration::from_secs(5), true)?;
    let refused = verify_secret_key_once(&client, &base_url, "bad-key", "18.7.0").await;
    assert_eq!(
        refused,
        KeyVerificationOutcome::Refused("HTTP 404".to_string())
    );

    // Valid HostCollector run against mock server using temp config.json.
    let dir = tempdir()?;
    let cfg_path = dir.path().join("config.json");
    HostConfigFile {
        secret_key: "valid-key".to_string(),
        oneuptime_url: base_url.clone(),
        ..HostConfigFile::default()
    }
    .save_to_path(&cfg_path)?;

    let ctx = host_ctx(EnvSource::from_pairs([
        (
            "ONEUPTIME_AGENT_CONFIG_PATH",
            cfg_path.to_string_lossy().as_ref(),
        ),
        ("ONEUPTIME_URL", base_url.as_str()),
    ]))?;
    let agent_version = ctx.config.agent_version.clone();
    let collector = HostCollector::with_intervals(
        Duration::from_millis(50),
        Duration::from_secs(60),
        Duration::ZERO,
    );
    let (tx, rx) = watch::channel(false);
    let handle = tokio::spawn(async move { collector.run(ctx, rx).await });
    wait_until(|| !state.lock().reports.is_empty()).await?;
    tx.send(true)?;
    joined(handle).await??;

    let seen = state.lock();
    assert_eq!(seen.verify_versions, vec![Some(agent_version.clone())]);
    assert_eq!(seen.report_versions[0], Some(agent_version));
    let envelope: ServerMonitorIngestEnvelope = serde_json::from_value(seen.reports[0].clone())?;
    let first = &envelope.server_monitor_response;
    assert_eq!(first.secret_key, "valid-key");
    assert!(!first.only_check_request_received_at);
    assert!(!first.hostname.is_empty());
    assert!(first.basic_infrastructure_metrics.cpu_metrics.is_some());
    assert!(first.basic_infrastructure_metrics.memory_metrics.is_some());
    assert!(first.basic_infrastructure_metrics.load_metrics.is_some());
    // The watched filters from verification ride along with the processes.
    assert_eq!(
        first.watched_processes.as_ref().map(|w| w.names.clone()),
        Some(vec!["systemd".to_string()])
    );
    Ok(())
}

#[tokio::test]
async fn host_verify_outcomes_backoff_errors_and_env_config_resolution(
) -> Result<(), Box<dyn std::error::Error>> {
    use axum::response::Redirect;

    assert_eq!(HostCollector::default().name(), "host");

    // IngestBackoff with Retry-After, client error, transient, and zero base jitter
    let mut backoff = IngestBackoff::default();
    let now = Utc::now();
    let d_ra = backoff.record_failure(
        Some(StatusCode::TOO_MANY_REQUESTS),
        Some(Duration::from_secs(10)),
        now,
    );
    assert!(d_ra >= Duration::from_secs(10));
    assert!(backoff.should_skip(now + chrono::Duration::seconds(1)));
    let d_zero_ra = backoff.record_failure(
        Some(StatusCode::TOO_MANY_REQUESTS),
        Some(Duration::ZERO),
        now,
    );
    assert_eq!(d_zero_ra, Duration::ZERO);
    let d_500 = backoff.record_failure(Some(StatusCode::INTERNAL_SERVER_ERROR), None, now);
    assert!(d_500 >= Duration::from_secs(5));
    let d_400 = backoff.record_failure(Some(StatusCode::BAD_REQUEST), None, now);
    assert!(d_400 >= Duration::from_secs(30));
    backoff.record_success();
    assert!(!backoff.should_skip(now));
    assert_eq!(
        jitter_delay(
            Duration::ZERO,
            Duration::from_secs(1),
            Duration::from_secs(5)
        ),
        Duration::from_secs(1)
    );

    // verify_secret_key outcomes: empty key, 503 NotVerified, 403 Refused, cross-server redirect Refused, transport NotVerified
    let app = Router::new()
        .route(
            "/server-monitor/secret-key/verify/transient-key",
            get(|| async {
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    [("retry-after", "15")],
                    "busy",
                )
            }),
        )
        .route(
            "/server-monitor/secret-key/verify/bad-key",
            get(|| async { StatusCode::FORBIDDEN }),
        )
        .route(
            "/server-monitor/secret-key/verify/redir-key",
            get(|| async { Redirect::temporary("http://other.invalid/steal") }),
        );
    let base = serve(app).await?;
    let client = build_http_client(None, Duration::from_secs(5), true)?;

    assert!(matches!(
        verify_secret_key_once(&client, &base, "   ", "").await,
        KeyVerificationOutcome::Refused(_)
    ));
    assert!(matches!(
        verify_secret_key_once(&client, &base, "transient-key", "1.0").await,
        KeyVerificationOutcome::NotVerified {
            retry_after: Some(_),
            ..
        }
    ));
    assert!(matches!(
        verify_secret_key_once(&client, &base, "bad-key", "1.0").await,
        KeyVerificationOutcome::Refused(_)
    ));
    assert!(matches!(
        verify_secret_key_once(&client, &base, "redir-key", "1.0").await,
        KeyVerificationOutcome::Refused(_)
    ));
    assert!(matches!(
        verify_secret_key_once(&client, "http://127.0.0.1:1", "net-key", "1.0").await,
        KeyVerificationOutcome::NotVerified { .. }
    ));

    // post_server_monitor_report transport error redacts secret key
    let report = ServerMonitorReport {
        secret_key: "top-secret-xyz".to_string(),
        request_received_at: Utc::now().to_rfc3339(),
        only_check_request_received_at: false,
        hostname: "h".to_string(),
        agent_version: "1.0".to_string(),
        basic_infrastructure_metrics: BasicInfrastructureMetrics::default(),
        processes: None,
        watched_processes: None,
    };
    let post_err = post_server_monitor_report(&client, "http://127.0.0.1:1", &report)
        .await
        .err()
        .ok_or("nothing listens on port 1")?;
    assert!(!post_err.to_string().contains("top-secret-xyz"));

    // HostCollector env-var resolution (ONEUPTIME_SECRET_KEY + HTTPS_PROXY) & refused key exits with error
    let tmp = tempfile::tempdir()?;
    let missing_cfg = tmp.path().join("no-config.json");
    let mut env = EnvSource::new();
    env.set("ONEUPTIME_AGENT_CONFIG_PATH", missing_cfg.to_string_lossy());
    env.set("ONEUPTIME_SECRET_KEY", "bad-key");
    env.set("ONEUPTIME_URL", &base);
    let env = Arc::new(env);
    let rt_cfg = Arc::new(AgentRuntimeConfig::from_env(
        vec![CollectorKind::Host],
        &env,
    )?);
    let ctx = CollectorContext {
        config: rt_cfg,
        env,
        otlp: Arc::new(OtlpExporter::new(OtlpExporterConfig::new(&base, "tok"))?),
        health: Arc::new(HealthState::new("test")),
        http: client,
    };
    let (_tx, rx) = watch::channel(false);
    let col = HostCollector::with_intervals(
        Duration::from_millis(20),
        Duration::from_secs(60),
        Duration::ZERO,
    );
    assert!(col.run(ctx, rx).await.is_err());

    // Exercise /proc parser fallback & malformed-line paths
    assert!(parse_proc_stat_system("not-cpu\ncpu bad\n").is_none());
    let s1 = ProcStatSnapshot {
        total: CpuTimesSample {
            user: 10,
            nice: 0,
            system: 5,
            idle: 85,
            iowait: 0,
            irq: 0,
            softirq: 0,
            steal: 0,
        },
        per_core: vec![CpuTimesSample {
            user: 5,
            nice: 0,
            system: 5,
            idle: 90,
            iowait: 0,
            irq: 0,
            softirq: 0,
            steal: 0,
        }],
        boot_time: 0,
    };
    let cpu_same = compute_cpu_metrics(&s1, &s1);
    assert_eq!(cpu_same.per_core_percent, vec![0.0]);
    assert!(parse_proc_meminfo("MemTotal: 0 kB\n").is_none());
    let mem_no_avail =
        parse_proc_meminfo("MemTotal: 1000 kB\nMemFree: 200 kB\nBuffers: 100 kB\nCached: 300 kB\n")
            .ok_or("meminfo without MemAvailable parses")?;
    assert_eq!(mem_no_avail.free, 200 * 1024);
    assert_eq!(mem_no_avail.available, 600 * 1024);
    assert_eq!(mem_no_avail.used, 400 * 1024);
    assert!(parse_proc_loadavg("bad").is_none());
    assert!(parse_proc_uptime("bad").is_none());
    assert!(parse_proc_socket_counts("garbage\n", "", "Ip: Foo\nIp: 1\n").is_none());
    assert!(parse_proc_diskstats("too short\n").is_empty());
    assert!(parse_proc_mounts("short\n/dev/loop0 /snap squashfs ro 0 0\n").is_empty());
    Ok(())
}

#[test]
fn proc_stat_skips_blank_lines_and_an_unparsable_btime() -> Result<(), &'static str> {
    let snap = parse_proc_stat_system("\ncpu 1 2 3 4\nbtime soon\n").ok_or("cpu line parses")?;
    assert_eq!(snap.total.user, 1);
    assert_eq!(snap.total.idle, 4);
    assert_eq!(snap.boot_time, 0);
    Ok(())
}

#[test]
fn a_core_without_a_previous_sample_reports_zero_percent() -> Result<(), &'static str> {
    let prev = parse_proc_stat_system("cpu 10 0 10 80\ncpu0 10 0 10 80\n").ok_or("prev")?;
    let curr = parse_proc_stat_system("cpu 30 0 30 140\ncpu0 20 0 20 160\ncpu1 10 0 10 0\n")
        .ok_or("curr")?;
    let cpu = compute_cpu_metrics(&prev, &curr);
    assert_eq!(cpu.cores, 2);
    assert_eq!(cpu.per_core_percent[1], 0.0);
    assert!(cpu.per_core_percent[0] > 0.0);
    Ok(())
}

#[test]
fn meminfo_ignores_lines_without_a_colon_or_a_number() -> Result<(), &'static str> {
    let mem = parse_proc_meminfo("garbage\nMemTotal: 1000 kB\nHugePages_Surp: none\n")
        .ok_or("MemTotal is enough")?;
    assert_eq!(mem.total, 1000 * 1024);
    Ok(())
}

#[test]
fn negative_or_infinite_uptime_is_rejected() {
    assert_eq!(parse_proc_uptime("-5.0 1.0"), None);
    assert_eq!(parse_proc_uptime("inf 1.0"), None);
}

#[test]
fn net_dev_skips_lines_without_a_colon_or_with_too_few_counters() {
    let net = parse_proc_net_dev(
        "header 1\nheader 2\ngarbage\n  eth1: 1 2 3\n  eth0: 1000 10 1 2 0 0 0 0 2000 20 3 4 0 0 0 0\n",
    );
    assert_eq!(net.interfaces.len(), 1);
    assert_eq!(net.interfaces[0].interface_name, "eth0");
}

#[test]
fn socket_counts_skip_other_fields_and_bad_inuse_values() {
    // TCP: `inuse` after another pair; UDP: negative; TCP6: not a number.
    let counts = parse_proc_socket_counts(
        "TCP: orphan 0 inuse 5\nUDP: inuse -1 mem 2\n",
        "TCP6: inuse x\nUDP6: inuse 2\n",
        "",
    );
    assert_eq!(counts, Some((7, 0)));
}

#[test]
fn snmp_established_count_ignores_mismatched_negative_and_garbled_rows() {
    assert_eq!(
        parse_snmp_curr_estab("Tcp: CurrEstab Other\nTcp: 5\n"),
        None
    );
    assert_eq!(parse_snmp_curr_estab("Tcp: CurrEstab\nTcp: -1\n"), None);
    assert_eq!(parse_snmp_curr_estab("Tcp: CurrEstab\nTcp: many\n"), None);
    assert_eq!(parse_snmp_curr_estab("Tcp: CurrEstab\nTcp: 4\n"), Some(4));
}

#[test]
fn disk_io_lookup_tries_exact_trimmed_and_basename_keys() {
    let counters =
        parse_proc_diskstats("8 1 sda1 1 0 2 0 3 0 4 0 0 5 0\n253 0 dm-0 6 0 7 0 8 0 9 0 0 10 0\n");
    assert_eq!(
        lookup_disk_io(&counters, "sda1").map(|io| io.read_count),
        Some(1)
    );
    assert_eq!(
        lookup_disk_io(&counters, "sda1/").map(|io| io.read_count),
        Some(1)
    );
    assert_eq!(
        lookup_disk_io(&counters, "C:\\dev\\dm-0").map(|io| io.read_count),
        Some(6)
    );
    assert_eq!(lookup_disk_io(&counters, "nvme0n1"), None);
}

#[test]
fn statfs_needs_four_numbers_and_an_empty_fs_has_no_percentages() {
    assert_eq!(parse_statfs_line("4096 10"), None);
    assert_eq!(parse_statfs_line("4096 0 0 0"), Some((0, 0, 0, 0.0, 0.0)));
}

#[test]
fn pid_stat_rejects_misordered_parens_and_short_lines() {
    assert_eq!(parse_proc_pid_stat("1 )x( S 1"), None);
    assert_eq!(parse_proc_pid_stat("1 (app) S 1 2 3"), None);
}

#[test]
fn status_without_a_uid_line_has_no_uid() {
    assert_eq!(parse_proc_status_uid("Name:\tapp\nGid:\t5\n"), None);
}

#[test]
fn passwd_skips_short_and_non_numeric_entries() {
    let users = parse_etc_passwd("broken\nbad:x:notnum:0\nok:x:5:5::/:/bin/sh\n");
    assert_eq!(users.len(), 1);
    assert_eq!(users.get(&5).map(String::as_str), Some("ok"));
}

#[test]
fn os_release_ignores_lines_without_an_equals_sign() {
    assert_eq!(
        parse_os_release("# a comment\nID=alpine\n"),
        ("alpine".to_string(), "alpine".to_string(), String::new())
    );
}

/// A `/proc/<pid>/stat` line for `app` with the given CPU ticks (start tick 500, 250 pages).
fn pid_stat(pid: i32, user_ticks: u64) -> String {
    format!("{pid} (app) S 1 {pid} {pid} 0 -1 4194304 10 0 0 0 {user_ticks} 30 0 0 20 0 4 0 500 10000 250 0")
}

/// Writes a fixture file, creating its directory first.
fn write_file(path: &Path, content: &str) -> std::io::Result<()> {
    path.parent().map_or(Ok(()), fs::create_dir_all)?;
    fs::write(path, content)
}

#[test]
fn reader_without_a_hostname_file_reports_unknown() -> TestResult {
    let root = tempdir()?;
    let reader = LinuxMetricsReader::new(root.path(), root.path());
    assert_eq!(reader.read_hostname(), "unknown");
    Ok(())
}

#[test]
fn connection_counts_stay_zero_without_usable_sockstat() -> TestResult {
    let net_dev = "h1\nh2\n  eth0: 1 2 0 0 0 0 0 0 3 4 0 0 0 0 0 0\n";
    let missing = tempdir()?;
    write_file(&missing.path().join("net/dev"), net_dev)?;
    let empty = tempdir()?;
    write_file(&empty.path().join("net/dev"), net_dev)?;
    write_file(&empty.path().join("net/sockstat"), "sockets: used 3\n")?;
    for root in [missing.path(), empty.path()] {
        let net = LinuxMetricsReader::new(root, root)
            .read_network()
            .ok_or("net/dev is readable")?;
        assert_eq!(net.interfaces.len(), 1);
        assert_eq!((net.connections_total, net.connections_established), (0, 0));
    }
    Ok(())
}

#[test]
fn disks_whose_mountpoint_cannot_be_inspected_are_skipped() -> TestResult {
    let root = tempdir()?;
    write_file(
        &root.path().join("mounts"),
        "/dev/sdz9 /nonexistent-ou-agent-mount ext4 rw 0 0\n/dev/root / ext4 rw 0 0\n",
    )?;
    let disks = LinuxMetricsReader::new(root.path(), root.path())
        .read_disks()
        .ok_or("mounts is readable")?;
    let paths: Vec<&str> = disks.iter().map(|d| d.disk_path.as_str()).collect();
    assert_eq!(paths, vec!["/"]);
    Ok(())
}

#[test]
fn processes_of_an_unreadable_proc_root_are_unknown() -> TestResult {
    let root = tempdir()?;
    let reader = LinuxMetricsReader::new(root.path().join("missing"), root.path());
    assert_eq!(reader.read_processes(0, None, 10), (None, 0));
    Ok(())
}

#[test]
fn entries_that_are_not_readable_pid_dirs_are_skipped() -> TestResult {
    use std::os::unix::ffi::OsStrExt;
    let root = tempdir()?;
    for dir in ["abc", "0", "99999999999", "12"] {
        fs::create_dir(root.path().join(dir))?;
    }
    fs::create_dir(root.path().join(std::ffi::OsStr::from_bytes(b"\xff")))?;
    write_file(&root.path().join("13/stat"), "13 (broken")?;
    write_file(&root.path().join("42/stat"), &pid_stat(42, 120))?;
    let reader = LinuxMetricsReader::new(root.path(), root.path());
    let (procs, listed) = reader.read_processes(0, None, 10);
    // 12 (no stat), 13 (bad stat) and 42 are pid dirs; only 42 is readable.
    assert_eq!(listed, 3);
    let procs = procs.ok_or("pid 42 is reported")?;
    assert_eq!(procs.len(), 1);
    assert_eq!(procs[0].pid, 42);
    assert_eq!(procs[0].memory_bytes, 250 * 4096);
    // Without a known total, memory share is reported as zero.
    assert_eq!(procs[0].memory_percent, 0.0);
    Ok(())
}

#[test]
fn pid_dirs_without_readable_stats_are_counted_but_not_listed() -> TestResult {
    let root = tempdir()?;
    fs::create_dir(root.path().join("12"))?;
    let reader = LinuxMetricsReader::new(root.path(), root.path());
    assert_eq!(reader.read_processes(1 << 30, None, 10), (None, 1));
    Ok(())
}

#[test]
fn cpu_percent_is_zero_when_a_process_cpu_time_goes_backwards() -> TestResult {
    let root = tempdir()?;
    let stat = root.path().join("42/stat");
    let reader = LinuxMetricsReader::new(root.path(), root.path());
    let cpu_of = |ticks: u64| -> Result<f64, Box<dyn std::error::Error>> {
        write_file(&stat, &pid_stat(42, ticks))?;
        let procs = reader.read_processes(1 << 30, None, 10).0.ok_or("pid 42")?;
        Ok(procs[0].cpu_percent)
    };
    assert_eq!(cpu_of(100)?, 0.0);
    assert!(cpu_of(200)? > 0.0);
    assert_eq!(cpu_of(150)?, 0.0);
    Ok(())
}

#[test]
fn report_without_processes_omits_the_watched_filters() -> TestResult {
    let root = tempdir()?;
    let watch = WatchedProcesses {
        names: vec!["nginx".to_string()],
        ..WatchedProcesses::default()
    };
    let report =
        LinuxMetricsReader::new(root.path(), root.path()).collect_report("k", "1.0", Some(&watch));
    assert_eq!(report.processes, None);
    assert_eq!(report.watched_processes, None);
    Ok(())
}

fn numbered_procs(count: i32) -> Vec<ServerProcess> {
    (1..=count)
        .map(|pid| ServerProcess {
            pid,
            name: format!("p{pid}"),
            ..ServerProcess::default()
        })
        .collect()
}

fn pids(procs: &[ServerProcess]) -> Vec<i32> {
    procs.iter().map(|p| p.pid).collect()
}

#[test]
fn selection_keeps_everything_when_uncapped_or_under_the_cap() {
    assert_eq!(
        pids(&select_top_and_watched_processes(
            numbered_procs(3),
            None,
            0
        )),
        vec![1, 2, 3]
    );
    assert_eq!(
        pids(&select_top_and_watched_processes(
            numbered_procs(3),
            None,
            3
        )),
        vec![1, 2, 3]
    );
}

#[test]
fn selection_without_watched_filters_is_just_the_top() {
    assert_eq!(
        pids(&select_top_and_watched_processes(
            numbered_procs(5),
            None,
            2
        )),
        vec![1, 2]
    );
}

#[test]
fn watched_pid_beyond_the_top_is_appended() {
    let watch = WatchedProcesses {
        pids: vec!["4".to_string()],
        ..WatchedProcesses::default()
    };
    assert_eq!(
        pids(&select_top_and_watched_processes(
            numbered_procs(5),
            Some(&watch),
            2
        )),
        vec![1, 2, 4]
    );
}

#[cfg(unix)]
struct FifoReadTrap {
    path: std::path::PathBuf,
    opened: Arc<std::sync::atomic::AtomicBool>,
    done: Arc<std::sync::atomic::AtomicBool>,
    handle: std::thread::JoinHandle<()>,
}

#[cfg(unix)]
impl FifoReadTrap {
    fn new(
        path: std::path::PathBuf,
        payload: &'static str,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let status = std::process::Command::new("mkfifo").arg(&path).status()?;
        if !status.success() {
            return Err(format!("mkfifo failed for {}", path.display()).into());
        }
        let opened = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let bg_path = path.clone();
        let bg_opened = Arc::clone(&opened);
        let bg_done = Arc::clone(&done);
        let handle = std::thread::spawn(move || {
            if let Ok(mut file) = fs::File::create(&bg_path) {
                if !bg_done.load(std::sync::atomic::Ordering::SeqCst) {
                    bg_opened.store(true, std::sync::atomic::Ordering::SeqCst);
                }
                let _ = std::io::Write::write_all(&mut file, payload.as_bytes());
            }
        });
        Ok(Self {
            path,
            opened,
            done,
            handle,
        })
    }

    fn finish(self) -> Result<bool, Box<dyn std::error::Error>> {
        self.done.store(true, std::sync::atomic::Ordering::SeqCst);
        let was_opened = self.opened.load(std::sync::atomic::Ordering::SeqCst);
        if !was_opened {
            let _ = fs::File::open(&self.path);
        }
        self.handle
            .join()
            .map_err(|_| "fifo trap thread panicked")?;
        Ok(was_opened)
    }
}

#[cfg(unix)]
fn pid_stat_with_comm_and_rss(pid: i32, comm: &str, rss_pages: u64) -> String {
    format!(
        "{pid} ({comm}) S 1 {pid} {pid} 0 -1 4194304 10 0 0 0 100 30 0 0 20 0 4 0 500 10000 {rss_pages} 0"
    )
}

#[cfg(unix)]
#[test]
fn read_processes_does_not_open_cmdline_or_status_for_non_selected_pids() -> TestResult {
    let root = tempdir()?;
    write_file(
        &root.path().join("passwd"),
        "root:x:0:0:root:/root:/bin/sh\n",
    )?;
    // Top-2 by RSS: pid 10 (5000 pages) and pid 20 (4000 pages).
    // Below top-2: pid 30 (300 pages, watched by name), pid 50 (50 pages, neither top nor watched).
    write_file(
        &root.path().join("10/stat"),
        &pid_stat_with_comm_and_rss(10, "top-a", 5000),
    )?;
    fs::write(root.path().join("10/cmdline"), b"/usr/bin/top-a\0--run\0")?;
    write_file(&root.path().join("10/status"), "Uid:\t0\t0\t0\t0\n")?;

    write_file(
        &root.path().join("20/stat"),
        &pid_stat_with_comm_and_rss(20, "top-b", 4000),
    )?;
    fs::write(root.path().join("20/cmdline"), b"/usr/bin/top-b\0")?;
    write_file(&root.path().join("20/status"), "Uid:\t0\t0\t0\t0\n")?;

    write_file(
        &root.path().join("30/stat"),
        &pid_stat_with_comm_and_rss(30, "postgres", 300),
    )?;
    fs::write(
        root.path().join("30/cmdline"),
        b"/usr/lib/postgresql/bin/postgres\0-D\0/data\0",
    )?;
    write_file(&root.path().join("30/status"), "Uid:\t0\t0\t0\t0\n")?;

    write_file(
        &root.path().join("50/stat"),
        &pid_stat_with_comm_and_rss(50, "idle-worker", 50),
    )?;
    let cmdline_trap = FifoReadTrap::new(root.path().join("50/cmdline"), "/usr/bin/idle-worker\0")?;
    let status_trap = FifoReadTrap::new(root.path().join("50/status"), "Uid:\t0\t0\t0\t0\n")?;

    let reader = LinuxMetricsReader::new(root.path(), root.path());
    let watched = WatchedProcesses {
        names: vec!["postgres".to_string()],
        ..WatchedProcesses::default()
    };
    let (procs, listed) = reader.read_processes(1 << 30, Some(&watched), 2);
    let opened_cmdline = cmdline_trap.finish()?;
    let opened_status = status_trap.finish()?;

    assert_eq!(listed, 4);
    let procs = procs.ok_or("expected selected processes")?;
    assert_eq!(pids(&procs), vec![10, 20, 30]);
    assert_eq!(procs[2].name, "postgres");
    assert_eq!(procs[2].username, "root");
    assert!(
        !opened_cmdline,
        "non-selected PID 50's /proc/50/cmdline must not be opened"
    );
    assert!(
        !opened_status,
        "non-selected PID 50's /proc/50/status must not be opened"
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn read_processes_watched_truncated_comm_checks_only_prefix_matches_and_skips_status_on_miss(
) -> TestResult {
    let root = tempdir()?;
    write_file(
        &root.path().join("passwd"),
        "root:x:0:0:root:/root:/bin/sh\n",
    )?;
    // Top-1 by RSS: pid 10 (5000 pages).
    write_file(
        &root.path().join("10/stat"),
        &pid_stat_with_comm_and_rss(10, "top-a", 5000),
    )?;
    fs::write(root.path().join("10/cmdline"), b"/usr/bin/top-a\0")?;
    write_file(&root.path().join("10/status"), "Uid:\t0\t0\t0\t0\n")?;

    // Below top-1, truncated 15-byte comm matching watched name after cmdline resolution.
    write_file(
        &root.path().join("20/stat"),
        &pid_stat_with_comm_and_rss(20, "prometheus-node", 400),
    )?;
    fs::write(
        root.path().join("20/cmdline"),
        b"/usr/bin/prometheus-node-exporter\0--collector.systemd\0",
    )?;
    write_file(&root.path().join("20/status"), "Uid:\t0\t0\t0\t0\n")?;

    // Below top-1, truncated 15-byte comm whose prefix cannot match "prometheus-node-exporter".
    write_file(
        &root.path().join("30/stat"),
        &pid_stat_with_comm_and_rss(30, "unrelated-longp", 300),
    )?;
    let miss_cmdline_trap = FifoReadTrap::new(
        root.path().join("30/cmdline"),
        "/usr/bin/unrelated-longproc\0",
    )?;
    let miss_status_trap = FifoReadTrap::new(root.path().join("30/status"), "Uid:\t0\t0\t0\t0\n")?;

    // Below top-1, same 15-byte prefix but different full binary name: cmdline checked, status skipped.
    write_file(
        &root.path().join("40/stat"),
        &pid_stat_with_comm_and_rss(40, "prometheus-node", 500),
    )?;
    fs::write(
        root.path().join("40/cmdline"),
        b"/usr/bin/prometheus-node-other\0",
    )?;
    let prefix_miss_status_trap =
        FifoReadTrap::new(root.path().join("40/status"), "Uid:\t0\t0\t0\t0\n")?;

    let reader = LinuxMetricsReader::new(root.path(), root.path());
    let watched = WatchedProcesses {
        names: vec!["prometheus-node-exporter".to_string()],
        ..WatchedProcesses::default()
    };
    let (procs, listed) = reader.read_processes(1 << 30, Some(&watched), 1);
    let opened_miss_cmdline = miss_cmdline_trap.finish()?;
    let opened_miss_status = miss_status_trap.finish()?;
    let opened_prefix_miss_status = prefix_miss_status_trap.finish()?;

    assert_eq!(listed, 4);
    let procs = procs.ok_or("expected selected processes")?;
    assert_eq!(pids(&procs), vec![10, 20]);
    assert_eq!(procs[1].name, "prometheus-node-exporter");
    assert_eq!(procs[1].username, "root");
    assert!(
        !opened_miss_cmdline,
        "truncated comm with unrelated prefix must not open cmdline"
    );
    assert!(
        !opened_miss_status,
        "truncated comm with unrelated prefix must not open status"
    );
    assert!(
        !opened_prefix_miss_status,
        "prefix-matching cmdline that does not match watched name must not open status"
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn read_processes_watched_command_and_pid_below_top_skip_status_of_unmatched_pids() -> TestResult {
    let root = tempdir()?;
    write_file(
        &root.path().join("passwd"),
        "root:x:0:0:root:/root:/bin/sh\n",
    )?;
    write_file(
        &root.path().join("10/stat"),
        &pid_stat_with_comm_and_rss(10, "top-a", 5000),
    )?;
    fs::write(root.path().join("10/cmdline"), b"/usr/bin/top-a\0")?;
    write_file(&root.path().join("10/status"), "Uid:\t0\t0\t0\t0\n")?;

    // Unmatched remainder process: cmdline is checked for watched.commands, status is NOT opened.
    write_file(
        &root.path().join("20/stat"),
        &pid_stat_with_comm_and_rss(20, "idle-b", 400),
    )?;
    fs::write(
        root.path().join("20/cmdline"),
        b"/usr/bin/idle-b\0--quiet\0",
    )?;
    let idle_status_trap = FifoReadTrap::new(root.path().join("20/status"), "Uid:\t0\t0\t0\t0\n")?;

    // Matched by watched command.
    write_file(
        &root.path().join("30/stat"),
        &pid_stat_with_comm_and_rss(30, "python3", 300),
    )?;
    fs::write(root.path().join("30/cmdline"), b"python3\0worker.py\0")?;
    write_file(&root.path().join("30/status"), "Uid:\t0\t0\t0\t0\n")?;

    // Matched by watched PID.
    write_file(
        &root.path().join("40/stat"),
        &pid_stat_with_comm_and_rss(40, "helper", 200),
    )?;
    fs::write(root.path().join("40/cmdline"), b"/usr/bin/helper\0")?;
    write_file(&root.path().join("40/status"), "Uid:\t0\t0\t0\t0\n")?;

    // Lower-ranked unmatched process after all watched filters are satisfied: neither file opened.
    write_file(
        &root.path().join("50/stat"),
        &pid_stat_with_comm_and_rss(50, "tail", 100),
    )?;
    let tail_cmdline_trap = FifoReadTrap::new(root.path().join("50/cmdline"), "/usr/bin/tail\0")?;
    let tail_status_trap = FifoReadTrap::new(root.path().join("50/status"), "Uid:\t0\t0\t0\t0\n")?;

    let reader = LinuxMetricsReader::new(root.path(), root.path());
    let watched = WatchedProcesses {
        commands: vec!["python3 worker.py".to_string()],
        pids: vec!["40".to_string()],
        ..WatchedProcesses::default()
    };
    let (procs, listed) = reader.read_processes(1 << 30, Some(&watched), 1);
    let opened_idle_status = idle_status_trap.finish()?;
    let opened_tail_cmdline = tail_cmdline_trap.finish()?;
    let opened_tail_status = tail_status_trap.finish()?;

    assert_eq!(listed, 5);
    let procs = procs.ok_or("expected selected processes")?;
    assert_eq!(pids(&procs), vec![10, 30, 40]);
    assert_eq!(procs[1].command, "python3 worker.py");
    assert_eq!(procs[1].username, "root");
    assert_eq!(procs[2].username, "root");
    assert!(!opened_idle_status, "unmatched PID 20 must not open status");
    assert!(
        !opened_tail_cmdline,
        "PID 50 after all watched filters are satisfied must not open cmdline"
    );
    assert!(
        !opened_tail_status,
        "PID 50 after all watched filters are satisfied must not open status"
    );
    Ok(())
}

#[tokio::test]
async fn verification_without_an_agent_version_sends_no_version_header() -> TestResult {
    let (base, state) = start_server_monitor(StatusCode::OK, StatusCode::OK).await?;
    let client = build_http_client(None, Duration::from_secs(5), true)?;
    let expected = WatchedProcesses {
        names: vec!["systemd".to_string()],
        ..WatchedProcesses::default()
    };
    assert_eq!(
        verify_secret_key_once(&client, &base, "valid-key", " ").await,
        KeyVerificationOutcome::Accepted(Some(expected))
    );
    assert_eq!(state.lock().verify_versions, vec![None]);
    Ok(())
}

#[tokio::test]
async fn report_without_an_agent_version_is_posted_and_retry_after_is_returned() -> TestResult {
    let (base, state) = start_server_monitor(StatusCode::OK, StatusCode::TOO_MANY_REQUESTS).await?;
    let client = build_http_client(None, Duration::from_secs(5), true)?;
    let report = ServerMonitorReport {
        secret_key: "valid-key".to_string(),
        request_received_at: Utc::now().to_rfc3339(),
        only_check_request_received_at: false,
        hostname: "h".to_string(),
        agent_version: String::new(),
        basic_infrastructure_metrics: BasicInfrastructureMetrics::default(),
        processes: None,
        watched_processes: None,
    };
    let outcome = post_server_monitor_report(&client, &base, &report).await?;
    assert_eq!(
        outcome,
        (StatusCode::TOO_MANY_REQUESTS, Some(Duration::from_secs(7)))
    );
    let seen = state.lock();
    assert_eq!(seen.report_versions, vec![None]);
    assert_eq!(seen.reports[0]["serverMonitorResponse"]["hostname"], "h");
    Ok(())
}

#[test]
fn host_config_falls_back_to_the_runtime_proxy() -> TestResult {
    let dir = tempdir()?;
    let missing = dir.path().join("config.json");
    let ctx = host_ctx(EnvSource::from_pairs([
        (
            "ONEUPTIME_AGENT_CONFIG_PATH",
            missing.to_string_lossy().as_ref(),
        ),
        ("ONEUPTIME_SECRET_KEY", "k"),
        ("HTTPS_PROXY", "http://proxy.local:3128"),
    ]))?;
    let cfg = HostCollector::new().resolve_host_config(&ctx)?;
    assert_eq!(cfg.proxy_url, "http://proxy.local:3128");
    assert_eq!(cfg.secret_key, "k");

    // The port and the credentials config.json has for a proxy it does not name were never
    // the environment's proxy's: that one is used as it is given.
    HostConfigFile {
        proxy_port: "8080".to_string(),
        proxy_username: "ops".to_string(),
        proxy_password: "pw".to_string(),
        ..HostConfigFile::default()
    }
    .save_to_path(&missing)?;
    let cfg = HostCollector::new().resolve_host_config(&ctx)?;
    assert_eq!(
        cfg.effective_proxy_url()?.as_deref(),
        Some("http://proxy.local:3128/")
    );
    Ok(())
}

#[test]
fn host_config_file_proxy_wins_over_the_runtime_proxy() -> TestResult {
    let dir = tempdir()?;
    let path = dir.path().join("config.json");
    HostConfigFile {
        secret_key: "k".to_string(),
        oneuptime_url: "https://oneuptime.example".to_string(),
        proxy_url: "http://file-proxy:8080".to_string(),
        ..HostConfigFile::default()
    }
    .save_to_path(&path)?;
    let ctx = host_ctx(EnvSource::from_pairs([
        (
            "ONEUPTIME_AGENT_CONFIG_PATH",
            path.to_string_lossy().as_ref(),
        ),
        ("HTTPS_PROXY", "http://proxy.local:3128"),
    ]))?;
    let cfg = HostCollector::new().resolve_host_config(&ctx)?;
    assert_eq!(cfg.proxy_url, "http://file-proxy:8080");
    Ok(())
}

/// Many programs keep a secret of their own in `SECRET_KEY`, which a service or a container of
/// the same machine gets too.
#[tokio::test]
async fn the_agent_sends_its_configured_key_and_no_secret_of_another_program() -> TestResult {
    let dir = tempdir()?;
    let configured = dir.path().join("config.json");
    HostConfigFile {
        secret_key: "valid-key".to_string(),
        ..HostConfigFile::default()
    }
    .save_to_path(&configured)?;
    let missing = dir.path().join("missing.json");

    // What is in config.json, in ONEUPTIME_SECRET_KEY, and whether the agent has a key then.
    for (config, variable, has_key) in [
        (&configured, "key-of-another-monitor", true),
        (&configured, "", true),
        (&missing, "valid-key", true),
        (&missing, "", false),
    ] {
        let (base, state) = start_server_monitor(StatusCode::OK, StatusCode::OK).await?;
        let ctx = host_ctx(EnvSource::from_pairs([
            (
                "ONEUPTIME_AGENT_CONFIG_PATH",
                config.to_string_lossy().as_ref(),
            ),
            ("ONEUPTIME_SECRET_KEY", variable),
            ("SECRET_KEY", "session-secret-of-another-program"),
            ("ONEUPTIME_URL", base.as_str()),
        ]))?;
        let collector = HostCollector::with_intervals(
            Duration::from_millis(50),
            Duration::from_secs(60),
            Duration::ZERO,
        );
        let (tx, rx) = watch::channel(false);
        let run = tokio::spawn(async move { collector.run(ctx, rx).await });
        if has_key {
            wait_until(|| !state.lock().reports.is_empty()).await?;
            tx.send(true)?;
        }
        let ended = tokio::time::timeout(Duration::from_secs(10), run).await??;
        assert_eq!(ended.is_ok(), has_key, "{ended:?}");
        let seen = state.lock();
        assert_eq!(seen.refused, Vec::<String>::new());
        assert_eq!(seen.verify_versions.is_empty(), !has_key);
        for report in &seen.reports {
            assert_eq!(report["serverMonitorResponse"]["secretKey"], "valid-key");
        }
    }
    Ok(())
}

#[tokio::test]
async fn transient_verification_failure_honors_retry_after_and_stops_on_shutdown() -> TestResult {
    let logs = LogCapture::start()?;
    let (base, state) =
        start_server_monitor(StatusCode::SERVICE_UNAVAILABLE, StatusCode::OK).await?;
    let ctx = host_ctx(EnvSource::from_pairs([
        (
            "ONEUPTIME_AGENT_CONFIG_PATH",
            "/nonexistent/ou-agent/config.json",
        ),
        ("ONEUPTIME_SECRET_KEY", "valid-key"),
        ("ONEUPTIME_URL", base.as_str()),
    ]))?;
    let (tx, rx) = watch::channel(false);
    let run = tokio::spawn(async move { HostCollector::new().run(ctx, rx).await });
    wait_until(|| {
        logs.text().is_ok_and(|text| {
            text.contains("The secret key could not be verified with OneUptime yet")
        })
    })
    .await?;
    tx.send(true)?;
    tokio::time::timeout(Duration::from_secs(10), run).await???;
    // Retry-After (15 s and up to a fifth more) outweighs the first 5 s backoff step.
    let said = logs.text()?;
    let waited = |seconds: u64| said.contains(&format!("wait_secs={seconds}"));
    assert!((15..=18).any(waited), "{said}");
    assert_eq!(state.lock().verify_versions.len(), 1);
    Ok(())
}

#[tokio::test]
async fn host_collector_stops_once_the_shutdown_sender_is_gone() -> TestResult {
    let (base, state) = start_server_monitor(StatusCode::OK, StatusCode::OK).await?;
    let ctx = host_ctx(EnvSource::from_pairs([
        (
            "ONEUPTIME_AGENT_CONFIG_PATH",
            "/nonexistent/ou-agent/config.json",
        ),
        ("ONEUPTIME_SECRET_KEY", "valid-key"),
        ("ONEUPTIME_URL", base.as_str()),
    ]))?;
    let collector = HostCollector::with_intervals(
        Duration::from_millis(50),
        Duration::from_secs(60),
        Duration::ZERO,
    );
    let (tx, rx) = watch::channel(false);
    let run = tokio::spawn(async move { collector.run(ctx, rx).await });
    wait_until(|| !state.lock().reports.is_empty()).await?;
    drop(tx);
    tokio::time::timeout(Duration::from_secs(10), run).await???;
    Ok(())
}

#[test]
fn issue_14469_host_metric_semantics_and_cross_os_parsers() -> TestResult {
    // 1. Physical filesystems from /proc/filesystems + zfs exclude NFS/CIFS/FUSE.
    let proc_fs = "nodev\tsysfs\nnodev\tproc\nnodev\tnfs4\nnodev\tcifs\nnodev\tfuse\nnodev\tzfs\n\text4\n\txfs\n";
    let allowed = parse_proc_filesystems(proc_fs);
    assert!(allowed.contains("ext4"));
    assert!(allowed.contains("xfs"));
    assert!(allowed.contains("zfs"));
    assert!(!allowed.contains("nfs4"));
    assert!(!allowed.contains("cifs"));
    assert!(!allowed.contains("fuse"));
    let mounts = "\
/dev/sda1 / ext4 rw 0 0
tank/data /data zfs rw 0 0
10.0.0.5:/export /mnt/nfs nfs4 rw 0 0
//nas/share /mnt/smb cifs rw 0 0
sshfs#host:/ /mnt/ssh fuse.sshfs rw 0 0
/dev/loop0 /snap/core squashfs ro 0 0
";
    let filtered = parse_proc_mounts_with_filesystems(mounts, Some(&allowed));
    let paths: Vec<&str> = filtered.iter().map(|m| m.mountpoint.as_str()).collect();
    assert_eq!(paths, vec!["/", "/data"]);
    // Without /proc/filesystems, fallback still excludes NFS/CIFS/FUSE.
    let fallback_filtered = parse_proc_mounts(mounts);
    let fb_paths: Vec<&str> = fallback_filtered
        .iter()
        .map(|m| m.mountpoint.as_str())
        .collect();
    assert_eq!(fb_paths, vec!["/", "/data"]);

    // 2. /proc/self/mountinfo resolves /dev/root major:minor against /proc/diskstats.
    let root = tempdir()?;
    write_file(&root.path().join("filesystems"), "\text4\n")?;
    write_file(&root.path().join("mounts"), "/dev/root / ext4 rw 0 0\n")?;
    write_file(
        &root.path().join("self/mountinfo"),
        "25 1 253:0 / / rw,relatime shared:1 - ext4 /dev/root rw\n",
    )?;
    write_file(
        &root.path().join("diskstats"),
        "253 0 dm-0 42 0 100 0 19 0 200 0 0 55 0\n",
    )?;
    let disks = LinuxMetricsReader::new(root.path(), root.path())
        .read_disks()
        .ok_or("disks readable")?;
    assert_eq!(disks.len(), 1);
    assert_eq!(disks[0].read_count, 42);
    assert_eq!(disks[0].write_count, 19);
    assert_eq!(disks[0].read_bytes, 100 * 512);

    // 3. Real OS page size from /proc/self/auxv (e.g., 64 KiB ARM64 pages).
    let mut auxv = Vec::new();
    for (k, v) in [(6usize, 65536usize), (17usize, 250usize), (0usize, 0usize)] {
        auxv.extend_from_slice(&k.to_ne_bytes());
        auxv.extend_from_slice(&v.to_ne_bytes());
    }
    assert_eq!(parse_linux_auxv(&auxv), (Some(65536), Some(250)));
    fs::create_dir_all(root.path().join("self"))?;
    fs::write(root.path().join("self/auxv"), &auxv)?;
    write_file(&root.path().join("42/stat"), &pid_stat(42, 100))?;
    assert_eq!(
        detect_system_page_size_and_clk_tck(root.path()),
        (65536, 250)
    );
    let arm_reader = LinuxMetricsReader::new(root.path(), root.path());
    let (arm_procs, _) = arm_reader.read_processes(1 << 34, None, 10);
    let p42 = &arm_procs.ok_or("pid 42")?[0];
    assert_eq!(p42.memory_bytes, 250 * 65536);
    // 4. Process status reports words, not single letters.
    assert_eq!(p42.status, "sleep");
    assert_eq!(linux_process_state_word('R'), "running");
    assert_eq!(linux_process_state_word('D'), "wait");
    assert_eq!(linux_process_state_word('Z'), "zombie");
    assert_eq!(linux_process_state_word('T'), "stop");

    // 5. Zero-traffic network interfaces are skipped.
    let net = parse_proc_net_dev(
        "h1\nh2\n  eth0: 1000 10 0 0 0 0 0 0 2000 20 0 0 0 0 0 0\n  eth1: 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0\n",
    );
    assert_eq!(net.interfaces.len(), 1);
    assert_eq!(net.interfaces[0].interface_name, "eth0");

    // 6. Virtualization detection populates HostMetrics.
    assert_eq!(
        detect_linux_virtualization(None, Some("KVM"), Some("QEMU"), None, false),
        ("kvm".to_string(), "guest".to_string())
    );
    assert_eq!(
        detect_linux_virtualization(Some("0::/docker/abc"), None, None, None, false),
        ("docker".to_string(), "guest".to_string())
    );
    write_file(&root.path().join("1/cgroup"), "0::/kubepods/pod123\n")?;
    let host_meta = arm_reader.read_host(1);
    assert_eq!(host_meta.virtualization_system, "kubernetes");
    assert_eq!(host_meta.virtualization_role, "guest");
    Ok(())
}

#[test]
fn resolves_truncated_linux_comm_from_proc_cmdline() -> TestResult {
    // Direct helper checks: 15-byte truncated comm recovered from argv[0].
    assert_eq!(
        resolve_process_name(
            "prometheus-node",
            Some(b"/usr/local/bin/prometheus-node-exporter\0--web.listen-address=:9100\0"),
        ),
        "prometheus-node-exporter"
    );
    // Script shebang case: argv[0] is interpreter, argv[1] is the script whose basename was truncated.
    assert_eq!(
        resolve_process_name(
            "custom-metrics-",
            Some(b"/usr/bin/python3\0/opt/scripts/custom-metrics-collector.py\0--daemon\0"),
        ),
        "custom-metrics-collector.py"
    );
    // A name with blanks is whole too, in a folder with blanks and beside options in a rewritten title.
    for (comm, cmdline, whole) in [
        (
            "Acme Order Work",
            &b"/opt/acme tools/bin/Acme Order Worker With A Long Name\086400\0"[..],
            "Acme Order Worker With A Long Name",
        ),
        (
            "chromium-browse",
            &b"/usr/lib/chromium-browser/chromium-browser --type=renderer --lang=en\0"[..],
            "chromium-browser",
        ),
        (
            "orders-listener",
            &b"orders-listener-main: worker for /srv/orders\0"[..],
            "orders-listener-main:",
        ),
    ] {
        assert_eq!(resolve_process_name(comm, Some(cmdline)), whole);
    }
    // Short (< 15 byte) comm is kept verbatim even if argv[0] starts with it.
    assert_eq!(
        resolve_process_name("node", Some(b"/usr/bin/node-exporter\0")),
        "node"
    );
    // Unrelated argv[0] (e.g. symlink / prctl rename) does not overwrite comm.
    assert_eq!(
        resolve_process_name("worker-thread-1", Some(b"/usr/bin/java\0-jar\0app.jar\0")),
        "worker-thread-1"
    );
    // Missing cmdline falls back to comm.
    assert_eq!(
        resolve_process_name("prometheus-node", None),
        "prometheus-node"
    );

    // End-to-end LinuxMetricsReader::read_processes test on a fake /proc tree.
    let root = tempdir()?;
    let pid_stat_line =
        "99 (prometheus-node) S 1 99 99 0 -1 4194304 0 0 0 0 10 5 0 0 20 0 1 0 100 0 250 0\n";
    write_file(&root.path().join("99/stat"), pid_stat_line)?;
    fs::write(
        root.path().join("99/cmdline"),
        b"/usr/bin/prometheus-node-exporter\0--collector.systemd\0",
    )?;
    let reader = LinuxMetricsReader::new(root.path(), root.path());
    let watched = WatchedProcesses {
        names: vec!["prometheus-node-exporter".to_string()],
        ..WatchedProcesses::default()
    };
    let (procs, count) = reader.read_processes(1 << 30, Some(&watched), 10);
    assert_eq!(count, 1);
    let list = procs.ok_or("expected pid 99 process")?;
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].pid, 99);
    assert_eq!(list[0].name, "prometheus-node-exporter");
    assert!(list[0].command.contains("prometheus-node-exporter"));
    Ok(())
}

#[test]
fn host_ids_are_trimmed_and_an_empty_or_zero_one_is_none() {
    assert_eq!(
        shared::parse_host_id("  550e8400-e29b-41d4-a716-446655440000\n").as_deref(),
        Some("550e8400-e29b-41d4-a716-446655440000")
    );
    assert_eq!(
        shared::parse_host_id("00000000-0000-0000-0000-000000000000\n"),
        None
    );
    assert_eq!(shared::parse_host_id("   \n"), None);
}

#[tokio::test]
async fn host_collector_honors_proxy_port_username_and_password_end_to_end() -> TestResult {
    let proxy_listener = TcpListener::bind("127.0.0.1:0").await?;
    let proxy_port = proxy_listener.local_addr()?.port();
    let captured_request = Arc::new(parking_lot::Mutex::new(Option::<String>::None));
    let captured_bg = Arc::clone(&captured_request);
    let proxy_task = tokio::spawn(async move {
        let Ok((mut stream, _)) = proxy_listener.accept().await else {
            return;
        };
        let mut buf = [0u8; 4096];
        let n = stream.read(&mut buf).await.unwrap_or(0);
        let head = String::from_utf8_lossy(&buf[..n]).into_owned();
        *captured_bg.lock() = Some(head);
        let _ = stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
            )
            .await;
    });

    let dir = tempdir()?;
    let cfg_path = dir.path().join("config.json");
    HostConfigFile {
        secret_key: "valid-key".to_string(),
        oneuptime_url: "http://oneuptime-proxy-target.invalid".to_string(),
        proxy_url: "http://127.0.0.1".to_string(),
        proxy_port: proxy_port.to_string(),
        proxy_username: "ops@corp".to_string(),
        proxy_password: "p:ss/word#1%41".to_string(),
    }
    .save_to_path(&cfg_path)?;

    let ctx = host_ctx(EnvSource::from_pairs([(
        "ONEUPTIME_AGENT_CONFIG_PATH",
        cfg_path.to_string_lossy().as_ref(),
    )]))?;
    let (tx, rx) = watch::channel(false);
    let collector = HostCollector::with_intervals(
        Duration::from_secs(60),
        Duration::from_secs(60),
        Duration::ZERO,
    );
    let run = tokio::spawn(async move { collector.run(ctx, rx).await });
    wait_until(|| captured_request.lock().is_some()).await?;
    tx.send(true)?;
    let _ = tokio::time::timeout(Duration::from_secs(5), run).await;
    let _ = tokio::time::timeout(Duration::from_secs(5), proxy_task).await;

    let raw = captured_request
        .lock()
        .clone()
        .ok_or("proxy never received request")?;
    let expected_b64 = base64::engine::general_purpose::STANDARD.encode("ops@corp:p:ss/word#1%41");
    let expected_header = format!("proxy-authorization: basic {expected_b64}");
    assert!(
        raw.to_ascii_lowercase()
            .contains(&expected_header.to_ascii_lowercase()),
        "proxy request must carry decoded Basic credentials from proxy_username/proxy_password; got:\n{raw}"
    );
    assert!(
        raw.contains("http://oneuptime-proxy-target.invalid/"),
        "proxy request must target oneuptime_url through configured proxy_port; got:\n{raw}"
    );
    Ok(())
}

#[test]
fn read_host_caches_static_facts_across_polls_while_updating_uptime_and_process_count() -> TestResult
{
    let root = tempdir()?;
    write_file(
        &root.path().join("os-release"),
        "ID=ubuntu\nID_LIKE=debian\nVERSION_ID=\"22.04\"\n",
    )?;
    write_file(&root.path().join("sys/kernel/osrelease"), "6.8.0-initial\n")?;
    write_file(&root.path().join("machine-id"), "host-id-initial\n")?;
    write_file(&root.path().join("1/cgroup"), "0::/docker/abc123\n")?;
    write_file(&root.path().join("cpuinfo"), "processor\t: 0\n")?;
    write_file(&root.path().join("uptime"), "100.50 90.00\n")?;

    let reader = LinuxMetricsReader::new(root.path(), root.path());
    let first = reader.read_host(10);
    assert_eq!(first.platform, "ubuntu");
    assert_eq!(first.platform_family, "debian");
    assert_eq!(first.platform_version, "22.04");
    assert_eq!(first.kernel_version, "6.8.0-initial");
    assert_eq!(first.host_id, "host-id-initial");
    assert_eq!(first.virtualization_system, "docker");
    assert_eq!(first.virtualization_role, "guest");
    assert_eq!(first.uptime_seconds, 100);
    assert_eq!(first.num_processes, 10);

    // Mutate every static host file as well as dynamic /proc/uptime.
    write_file(
        &root.path().join("os-release"),
        "ID=alpine\nVERSION_ID=\"3.20\"\n",
    )?;
    write_file(&root.path().join("sys/kernel/osrelease"), "6.9.0-changed\n")?;
    write_file(&root.path().join("machine-id"), "host-id-changed\n")?;
    write_file(&root.path().join("1/cgroup"), "0::/\n")?;
    write_file(&root.path().join("uptime"), "130.90 120.00\n")?;

    let second = reader.read_host(15);
    assert_eq!(
        second.platform, "ubuntu",
        "static OS platform should stay cached within the 1-hour TTL"
    );
    assert_eq!(second.platform_family, "debian");
    assert_eq!(second.platform_version, "22.04");
    assert_eq!(
        second.kernel_version, "6.8.0-initial",
        "static kernel version should stay cached within the 1-hour TTL"
    );
    assert_eq!(
        second.host_id, "host-id-initial",
        "static host_id should stay cached within the 1-hour TTL"
    );
    assert_eq!(second.virtualization_system, "docker");
    assert_eq!(second.virtualization_role, "guest");
    // Dynamic fields must still refresh on every tick.
    assert_eq!(second.uptime_seconds, 130);
    assert_eq!(second.num_processes, 15);
    Ok(())
}

#[test]
fn read_host_refreshes_cached_static_facts_once_max_age_elapses() -> TestResult {
    let root = tempdir()?;
    write_file(
        &root.path().join("os-release"),
        "ID=ubuntu\nID_LIKE=debian\nVERSION_ID=\"22.04\"\n",
    )?;
    write_file(&root.path().join("sys/kernel/osrelease"), "6.8.0-initial\n")?;
    write_file(&root.path().join("machine-id"), "host-id-initial\n")?;
    write_file(&root.path().join("1/cgroup"), "0::/docker/abc123\n")?;
    write_file(&root.path().join("uptime"), "100.0 90.0\n")?;

    let reader = LinuxMetricsReader::new(root.path(), root.path());
    let start = Instant::now();
    let initial = reader.read_host_at(10, start);
    assert_eq!(initial.platform, "ubuntu");
    assert_eq!(initial.kernel_version, "6.8.0-initial");

    write_file(
        &root.path().join("os-release"),
        "ID=ubuntu\nID_LIKE=debian\nVERSION_ID=\"24.04\"\n",
    )?;
    write_file(
        &root.path().join("sys/kernel/osrelease"),
        "6.11.0-upgraded\n",
    )?;
    write_file(&root.path().join("machine-id"), "host-id-upgraded\n")?;
    write_file(&root.path().join("1/cgroup"), "0::/\n")?;
    write_file(&root.path().join("uptime"), "3699.0 3500.0\n")?;

    // Just before the 1-hour expiry: cached static facts still stand.
    let before_expiry = reader.read_host_at(
        11,
        start + LINUX_HOST_FACTS_MAX_AGE - Duration::from_secs(1),
    );
    assert_eq!(before_expiry.platform_version, "22.04");
    assert_eq!(before_expiry.kernel_version, "6.8.0-initial");
    assert_eq!(before_expiry.host_id, "host-id-initial");
    assert_eq!(before_expiry.virtualization_system, "docker");
    assert_eq!(before_expiry.uptime_seconds, 3699);

    // At 1 hour: static facts are re-read from disk.
    write_file(&root.path().join("uptime"), "3700.0 3501.0\n")?;
    let after_expiry = reader.read_host_at(12, start + LINUX_HOST_FACTS_MAX_AGE);
    assert_eq!(after_expiry.platform_version, "24.04");
    assert_eq!(after_expiry.kernel_version, "6.11.0-upgraded");
    assert_eq!(after_expiry.host_id, "host-id-upgraded");
    assert_eq!(after_expiry.virtualization_system, "");
    assert_eq!(after_expiry.virtualization_role, "");
    assert_eq!(after_expiry.uptime_seconds, 3700);
    assert_eq!(after_expiry.num_processes, 12);
    Ok(())
}

/// The words the troubleshooting guide quotes name the proxy, whose URL may hold a password:
/// the agent's log can be read by every user of the host.
#[tokio::test]
async fn a_refused_secret_key_names_the_proxy_without_its_credentials() -> TestResult {
    let logs = LogCapture::start()?;
    let refusing = Router::new().fallback(|| async { StatusCode::NOT_FOUND });
    let proxy = serve(refusing).await?;
    let host = proxy.trim_start_matches("http://");

    let dir = tempdir()?;
    let cfg_path = dir.path().join("config.json");
    HostConfigFile {
        secret_key: "unknown-key".to_string(),
        oneuptime_url: "http://oneuptime.invalid".to_string(),
        proxy_url: format!("http://ops:hunter2@{host}"),
        ..HostConfigFile::default()
    }
    .save_to_path(&cfg_path)?;
    let ctx = host_ctx(EnvSource::from_pairs([(
        "ONEUPTIME_AGENT_CONFIG_PATH",
        cfg_path.to_string_lossy().as_ref(),
    )]))?;
    let (_tx, rx) = watch::channel(false);
    let collector = HostCollector::new();
    let ended = tokio::time::timeout(Duration::from_secs(10), collector.run(ctx, rx)).await?;
    assert!(ended.is_err(), "a refused key ends the collector");
    let text = logs.text()?;
    assert!(
        text.contains(&format!("Proxy URL (http://{host})")),
        "{text}"
    );
    assert!(!text.contains("hunter2"), "{text}");
    Ok(())
}

/// REGRESSION (#21768): Linux /proc/meminfo Cached includes Shmem (PostgreSQL shared_buffers,
/// tmpfs, /dev/shm). Used memory must be MemTotal - MemAvailable (or subtract Shmem from Cached
/// when MemAvailable is absent), so a database server nearing OOM triggers memory alerts.
#[test]
fn parse_proc_meminfo_counts_shared_memory_as_used() -> TestResult {
    // 64 GiB host with 16 GiB PostgreSQL shared_buffers in Cached/Shmem and only 8 GiB available.
    let mem_with_available = "\
MemTotal:       67108864 kB
MemFree:         4194304 kB
MemAvailable:    8388608 kB
Buffers:         1048576 kB
Cached:         20971520 kB
Shmem:          16777216 kB
SReclaimable:    1048576 kB
SwapTotal:             0 kB
SwapFree:              0 kB
";
    let m = parse_proc_meminfo(mem_with_available).ok_or("meminfo with Shmem parses")?;
    assert_eq!(m.total, 67_108_864 * 1024);
    assert_eq!(m.available, 8_388_608 * 1024);
    assert_eq!(m.used, (67_108_864 - 8_388_608) * 1024);
    assert!(
        (m.percent_used - 87.5).abs() < 0.01,
        "expected 87.5% used (including shared buffers), got {}",
        m.percent_used
    );
    assert!((m.percent_free - 12.5).abs() < 0.01);

    // Pre-3.14 kernel fallback without MemAvailable still subtracts Shmem from Cached.
    let mem_legacy = "\
MemTotal:       67108864 kB
MemFree:         4194304 kB
Buffers:         1048576 kB
Cached:         20971520 kB
Shmem:          16777216 kB
SReclaimable:    1048576 kB
";
    let legacy = parse_proc_meminfo(mem_legacy).ok_or("legacy meminfo parses")?;
    // reclaimable cached = (20 GiB + 1 GiB) - 16 GiB = 5 GiB; available = 4 + 1 + 5 = 10 GiB; used = 54 GiB.
    let expected_available = (4_194_304 + 1_048_576 + 5_242_880) * 1024;
    assert_eq!(legacy.available, expected_available);
    assert_eq!(legacy.used, 67_108_864 * 1024 - expected_available);
    assert!(
        (legacy.percent_used - 84.375).abs() < 0.01,
        "expected 84.375% used on legacy fallback, got {}",
        legacy.percent_used
    );
    Ok(())
}

/// REGRESSION (#21775): Linux truncates /proc/<pid>/stat comm at 15 bytes, which can split a
/// multi-byte UTF-8 character in half. The process must still be reported (with U+FFFD when
/// cmdline is empty, or with the full name recovered from cmdline), matched by watched-process
/// filters, and users added to /etc/passwd after startup must resolve without a restart.
#[test]
fn linux_processes_keep_mid_utf8_cut_names_and_reload_passwd() -> TestResult {
    let root = tempdir()?;
    let proc_root = root.path().join("proc");
    let etc_root = root.path().join("etc");
    fs::create_dir_all(&proc_root)?;
    fs::create_dir_all(&etc_root)?;

    fs::write(
        proc_root.join("stat"),
        "cpu  100 0 50 850 0 0 0 0\nbtime 1700000000\n",
    )?;
    fs::write(etc_root.join("passwd"), "root:x:0:0:root:/root:/bin/bash\n")?;

    // Full Cyrillic name "программа" (18 bytes UTF-8). First 15 bytes cut the 8th letter ('м',
    // 0xD0 0xBC) in half, leaving trailing lone 0xD0 — invalid UTF-8 in /proc/<pid>/stat.
    let full_cyrillic = "программа";
    let cut_comm_bytes = &full_cyrillic.as_bytes()[..15];
    assert!(std::str::from_utf8(cut_comm_bytes).is_err());

    // PID 101: mid-UTF-8 cut in stat AND status, WITH full name in cmdline.
    let pid101 = proc_root.join("101");
    fs::create_dir_all(&pid101)?;
    let mut stat101 = b"101 (".to_vec();
    stat101.extend_from_slice(cut_comm_bytes);
    stat101.extend_from_slice(
        b") S 1 101 101 0 -1 4194304 10 0 0 0 10 5 0 0 20 0 1 0 100 10000 50 18446744073709551615\n",
    );
    fs::write(pid101.join("stat"), &stat101)?;
    let mut status101 = b"Name:\t".to_vec();
    status101.extend_from_slice(cut_comm_bytes);
    status101.extend_from_slice(b"\nUid:\t1001\t1001\t1001\t1001\n");
    fs::write(pid101.join("status"), &status101)?;
    fs::write(
        pid101.join("cmdline"),
        format!("/usr/local/bin/{full_cyrillic}\0--serve\0").as_bytes(),
    )?;

    // PID 102: mid-UTF-8 cut in stat WITHOUT cmdline -> keeps U+FFFD for the cut byte.
    let pid102 = proc_root.join("102");
    fs::create_dir_all(&pid102)?;
    let mut stat102 = b"102 (".to_vec();
    stat102.extend_from_slice(cut_comm_bytes);
    stat102.extend_from_slice(
        b") S 1 102 102 0 -1 4194304 10 0 0 0 10 5 0 0 20 0 1 0 100 10000 40 18446744073709551615\n",
    );
    fs::write(pid102.join("stat"), &stat102)?;

    // Create reader BEFORE uid 1001 exists in /etc/passwd, then add uid 1001 afterwards.
    let reader = LinuxMetricsReader::new(&proc_root, &etc_root);
    fs::write(
        etc_root.join("passwd"),
        "root:x:0:0:root:/root:/bin/bash\nappuser:x:1001:1001:App:/home/appuser:/bin/sh\n",
    )?;

    // Cap reported list to 1 so watched-process enrichment exercises the non-ASCII truncated path.
    let watched = WatchedProcesses {
        names: vec![full_cyrillic.to_string()],
        commands: vec![],
        pids: vec!["102".to_string()],
    };
    let (procs, total) = reader.read_processes(1024 * 1024 * 1024, Some(&watched), 1);
    assert_eq!(total, 2);
    let procs = procs.ok_or("processes reported")?;

    let p101 = procs
        .iter()
        .find(|p| p.pid == 101)
        .ok_or("pid 101 must not be dropped")?;
    assert_eq!(p101.name, full_cyrillic);
    assert_eq!(p101.username, "appuser");

    let p102 = procs
        .iter()
        .find(|p| p.pid == 102)
        .ok_or("pid 102 must not be dropped")?;
    assert_eq!(p102.name, "програм\u{FFFD}");

    // Direct unit check on resolve_process_name with trailing U+FFFD.
    assert_eq!(
        resolve_process_name(
            "програм\u{FFFD}",
            Some(format!("/opt/{full_cyrillic}\0").as_bytes())
        ),
        full_cyrillic
    );
    assert_eq!(
        resolve_process_name("програм\u{FFFD}", None),
        "програм\u{FFFD}"
    );
    Ok(())
}
