use super::*;
use crate::config::{AgentRuntimeConfig, CollectorKind};
use crate::health::HealthState;
use crate::otlp::{OtlpExporter, OtlpExporterConfig};
use crate::test_support::{joined, LogCapture};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::{get, post};
use axum::Router;
use base64::Engine as _;
use flate2::read::GzDecoder;
use ou_config::EnvSource;
use serde_json::Value;
use std::future::IntoFuture;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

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
        next_key_verification_retry(Some(Duration::from_secs(200))),
        Duration::from_secs(300)
    );

    let now = Utc::now();
    let mut b = IngestBackoff::default();
    assert!(!b.should_skip(now));
    let d_transient = b.record_failure(
        Some(StatusCode::TOO_MANY_REQUESTS),
        Some(Duration::from_secs(12)),
        now,
    );
    assert!(d_transient >= Duration::from_secs(12) && d_transient <= Duration::from_secs(300));
    assert!(b.should_skip(now + chrono::Duration::seconds(1)));

    let d_client = b.record_failure(Some(StatusCode::UNAUTHORIZED), None, now);
    assert!(d_client >= Duration::from_secs(30) && d_client <= Duration::from_secs(1800));
    b.record_success();
    assert!(!b.should_skip(now));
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
    // Retry-After (15 s) outweighs the first 5 s backoff step.
    assert!(logs.text()?.contains("wait_secs=15"));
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
    let arm_reader = LinuxMetricsReader::new(root.path(), root.path());
    assert_eq!(arm_reader.page_size(), 65536);
    assert_eq!(arm_reader.clock_ticks_per_sec(), 250);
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

    // 7. macOS and Windows parsers produce complete metrics.
    let vm_stat = "Mach Virtual Memory Statistics: (page size of 16384 bytes)\nPages free: 10000.\nPages inactive: 20000.\nPages speculative: 1000.\nPages purgeable: 2000.\n";
    let mac_mem = parse_macos_vm_stat(vm_stat, 8 * 1024 * 1024 * 1024).ok_or("mac mem")?;
    assert_eq!(mac_mem.free, 10000 * 16384);
    assert!(mac_mem.used > 0 && mac_mem.percent_used > 0.0);
    assert_eq!(
        parse_macos_loadavg("{ 1.50 1.25 1.00 }"),
        Some(LoadMetrics {
            load1: 1.50,
            load5: 1.25,
            load15: 1.00,
        })
    );
    let mac_cpu =
        parse_macos_top_cpu("CPU usage: 12.5% user, 7.5% sys, 80.0% idle\n", 8).ok_or("mac cpu")?;
    assert!((mac_cpu.percent_used - 20.0).abs() < 0.01);
    assert_eq!(mac_cpu.cores, 8);
    let mac_disks = parse_df_posix_disks(
        "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/disk3s1 100000 40000 60000 40% /\ndevfs 200 200 0 100% /dev\n",
    );
    assert_eq!(mac_disks.len(), 1);
    assert_eq!(mac_disks[0].disk_path, "/");
    let mac_procs = parse_ps_processes(
        "  123 12.5 4096 R alice /usr/bin/node /usr/bin/node server.js\n",
        1 << 30,
    );
    assert_eq!(mac_procs.len(), 1);
    assert_eq!(mac_procs[0].name, "node");
    assert_eq!(mac_procs[0].status, "running");

    let win_json = r#"{"hostname":"WIN-SRV01","platform":"windows","platformVersion":"10.0.20348","kernelVersion":"20348","uptimeSeconds":3600,"cpu":{"percentUsed":25.5,"cores":4},"memory":{"total":8589934592,"free":2147483648},"disks":[{"diskPath":"C:","total":107374182400,"free":42949672960,"fstype":"NTFS"}],"processes":[{"pid":400,"name":"sqlservr","command":"sqlservr.exe","memoryBytes":536870912,"threads":24,"cpuPercent":8.5}]}"#;
    let (win_host, win_metrics, win_procs) =
        parse_windows_cim_snapshot(win_json).ok_or("win cim")?;
    assert_eq!(win_host, "WIN-SRV01");
    assert_eq!(win_metrics.cpu_metrics.as_ref().map(|c| c.cores), Some(4));
    assert_eq!(win_metrics.disk_metrics.as_ref().map(Vec::len), Some(1));
    assert_eq!(win_procs.len(), 1);
    assert_eq!(win_procs[0].name, "sqlservr");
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
fn bsd_metric_parsers_handle_freebsd_and_openbsd_formats() -> TestResult {
    // FreeBSD kern.cp_time (5 space-separated counters: user nice sys intr idle)
    let fbsd_cpu = parse_bsd_cp_time("200 50 100 50 600\n", 4).ok_or("freebsd cpu")?;
    assert_eq!(fbsd_cpu.cores, 4);
    assert!((fbsd_cpu.percent_used - 40.0).abs() < 1e-6);
    assert!((fbsd_cpu.time_user_percent - 20.0).abs() < 1e-6);
    assert!((fbsd_cpu.time_nice_percent - 5.0).abs() < 1e-6);
    assert!((fbsd_cpu.time_system_percent - 10.0).abs() < 1e-6);
    assert!((fbsd_cpu.time_irq_percent - 5.0).abs() < 1e-6);
    assert!((fbsd_cpu.time_idle_percent - 60.0).abs() < 1e-6);

    // OpenBSD kern.cp_time (6 comma-separated counters: user,nice,sys,spin,intr,idle)
    let obsd_cpu = parse_bsd_cp_time("100,0,50,50,50,750\n", 2).ok_or("openbsd cpu")?;
    assert_eq!(obsd_cpu.cores, 2);
    assert!((obsd_cpu.percent_used - 25.0).abs() < 1e-6);
    assert!((obsd_cpu.time_system_percent - 10.0).abs() < 1e-6);
    assert!(parse_bsd_cp_time("0 0 0 0 0", 2).is_none());
    assert!(parse_bsd_cp_time("bad", 2).is_none());

    // FreeBSD & OpenBSD loadavg
    let fbsd_load = parse_bsd_loadavg("{ 0.42 0.31 0.25 }\n").ok_or("fbsd load")?;
    assert!((fbsd_load.load1 - 0.42).abs() < 1e-6);
    let obsd_load = parse_bsd_loadavg("1.10 0.90 0.70").ok_or("obsd load")?;
    assert!((obsd_load.load5 - 0.90).abs() < 1e-6);

    // FreeBSD vm.stats memory (4 GiB total, 4 KiB pages)
    let fbsd_mem = parse_freebsd_vm_memory(
        4 * 1024 * 1024 * 1024,
        4096,
        262_144,
        131_072,
        65_536,
        65_536,
    )
    .ok_or("freebsd mem")?;
    assert_eq!(fbsd_mem.total, 4 * 1024 * 1024 * 1024);
    assert_eq!(fbsd_mem.free, 1024 * 1024 * 1024);
    assert_eq!(fbsd_mem.available, 2 * 1024 * 1024 * 1024);
    assert_eq!(fbsd_mem.used, 2 * 1024 * 1024 * 1024);
    assert!((fbsd_mem.percent_used - 50.0).abs() < 1e-6);
    assert!(parse_freebsd_vm_memory(0, 4096, 1, 0, 0, 0).is_none());

    // OpenBSD top -b -d1 memory
    let top_out = "load averages:  0.12,  0.10,  0.08\n\
        Memory: Real: 512M/1024M act/tot Free: 1536M Cache: 512M Swap: 128M/2048M\n";
    let obsd_mem =
        parse_openbsd_top_memory(4 * 1024 * 1024 * 1024, top_out).ok_or("openbsd mem")?;
    assert_eq!(obsd_mem.free, 1536 * 1024 * 1024);
    assert_eq!(obsd_mem.cached, 512 * 1024 * 1024);
    assert_eq!(obsd_mem.available, 2048 * 1024 * 1024);
    assert!((obsd_mem.percent_used - 50.0).abs() < 1e-6);
    assert_eq!(obsd_mem.swap_total, 2048 * 1024 * 1024);
    assert_eq!(obsd_mem.swap_used, 128 * 1024 * 1024);
    assert!(parse_openbsd_top_memory(4096, "no memory line").is_none());

    // FreeBSD & OpenBSD kern.boottime
    assert_eq!(
        parse_bsd_boottime(
            "{ sec = 1700000000, usec = 123456 } Tue Nov 14 22:13:20 2023\n",
            1700003600
        ),
        Some((1700000000, 3600))
    );
    assert_eq!(
        parse_bsd_boottime("1700000000\n", 1700000100),
        Some((1700000000, 100))
    );
    assert_eq!(parse_bsd_boottime("", 1700000000), None);
    Ok(())
}

#[cfg(unix)]
#[test]
fn run_command_with_timeout_returns_output_and_kills_stalled_subprocesses() {
    let ok = run_command_with_timeout(
        "/bin/sh",
        &["-c", "printf hello-metrics"],
        Duration::from_secs(5),
    );
    assert_eq!(ok.as_deref(), Some("hello-metrics"));

    let failed = run_command_with_timeout("/bin/sh", &["-c", "exit 1"], Duration::from_secs(5));
    assert_eq!(failed, None);

    let started = Instant::now();
    let timed_out = run_command_with_timeout(
        "/bin/sh",
        &["-c", "exec sleep 10"],
        Duration::from_millis(150),
    );
    assert_eq!(timed_out, None);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "stalled subprocess should be killed promptly, took {:?}",
        started.elapsed()
    );

    let err_with_stderr = run_command_with_timeout_result(
        "/bin/sh",
        &["-c", "echo boom >&2; exit 2"],
        Duration::from_secs(5),
    );
    assert!(
        err_with_stderr
            .as_ref()
            .is_err_and(|msg| msg.contains("boom")),
        "expected stderr diagnostic, got {err_with_stderr:?}"
    );
}

#[test]
fn windows_metrics_probe_handles_bom_warning_lines_single_disk_and_encoded_ps_command() -> TestResult
{
    // 1. BOM + leading PowerShell warning line + single-object disks & processes (PS 5.1 quirk).
    let noisy_json = "\u{feff}WARNING: module autoload took 2s\r\n{\"hostname\":\"runnervm6bgbx\",\"platform\":\"windows\",\"platformVersion\":\"10.0.26100\",\"kernelVersion\":\"26100\",\"uptimeSeconds\":120,\"cpu\":{\"percentUsed\":12.5,\"cores\":4},\"memory\":{\"total\":17179869184,\"free\":8589934592},\"disks\":{\"diskPath\":\"C:\",\"total\":107374182400,\"free\":53687091200,\"fstype\":\"NTFS\"},\"processes\":{\"pid\":400,\"name\":\"oneuptime-infrastructure-agent\",\"command\":\"oneuptime-infrastructure-agent\",\"memoryBytes\":33554432,\"threads\":8,\"cpuPercent\":0.0}}\r\n";
    let (host, metrics, procs) =
        parse_windows_cim_snapshot(noisy_json).ok_or("expected noisy snapshot to parse")?;
    assert_eq!(host, "runnervm6bgbx");
    assert_eq!(metrics.cpu_metrics.as_ref().map(|c| c.cores), Some(4));
    assert_eq!(
        metrics.memory_metrics.as_ref().map(|m| m.total),
        Some(17_179_869_184)
    );
    let disks = metrics.disk_metrics.as_ref().ok_or("disks")?;
    assert_eq!(disks.len(), 1);
    assert_eq!(disks[0].disk_path, "C:");
    assert_eq!(procs.len(), 1);
    assert_eq!(procs[0].pid, 400);

    // 2. PowerShell runner prefers native `pwsh` before Windows PowerShell 5.1 `powershell`,
    //    uses a timeout strictly below the 30s report interval, and avoids blocking Win32_Processor.
    let candidates = windows_powershell_candidates();
    assert_eq!(candidates.first().copied(), Some("pwsh"));
    assert_eq!(candidates.last().copied(), Some("powershell"));
    assert!(WINDOWS_METRICS_CMD_TIMEOUT > HOST_METRICS_CMD_TIMEOUT);
    assert!(WINDOWS_METRICS_CMD_TIMEOUT < DEFAULT_HOST_REPORT_INTERVAL);
    assert!(WINDOWS_METRICS_PS_SCRIPT.contains("[Environment]::ProcessorCount"));
    assert!(WINDOWS_METRICS_PS_SCRIPT.contains("[System.IO.DriveInfo]::GetDrives()"));
    assert!(!WINDOWS_METRICS_PS_SCRIPT.contains("Win32_Processor"));

    // 3. `-EncodedCommand` base64 UTF-16LE round-trips the full script losslessly.
    let encoded = encode_powershell_command(WINDOWS_METRICS_PS_SCRIPT);
    let raw = base64::engine::general_purpose::STANDARD.decode(&encoded)?;
    let (pairs, remainder) = raw.as_chunks::<2>();
    assert!(remainder.is_empty());
    let units: Vec<u16> = pairs.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
    let decoded = String::from_utf16(&units)?;
    assert_eq!(decoded, WINDOWS_METRICS_PS_SCRIPT);
    assert!(WINDOWS_METRICS_PS_SCRIPT.contains("MachineGuid"));
    assert!(WINDOWS_METRICS_PS_SCRIPT.contains("hostId = $hostId"));
    assert!(WINDOWS_METRICS_PS_SCRIPT.contains("bootTime = $bootTime"));
    Ok(())
}

#[test]
fn non_linux_host_id_and_macos_boottime_parsers_extract_stable_identity() -> TestResult {
    // macOS IOPlatformUUID from `ioreg -rd1 -c IOPlatformExpertDevice`
    let ioreg_sample = r#"
+-o Root  <class IORegistryEntry, id 0x100000100, retain 30>
  +-o Mac15,6  <class IOPlatformExpertDevice, id 0x100000110, registered, matched, active>
    {
      "model" = <"Mac15,6">
      "IOPlatformUUID" = "A1B2C3D4-E5F6-4789-ABCD-EF0123456789"
      "IOPlatformSerialNumber" = "C02XYZ123456"
    }
"#;
    assert_eq!(
        parse_macos_platform_uuid(ioreg_sample).as_deref(),
        Some("A1B2C3D4-E5F6-4789-ABCD-EF0123456789")
    );
    assert_eq!(
        parse_macos_platform_uuid(
            "\"IOPlatformUUID\" = \"00000000-0000-0000-0000-000000000000\"\n"
        ),
        None
    );
    assert_eq!(parse_macos_platform_uuid("no uuid here"), None);

    // macOS `sysctl -n kern.boottime` shares the BSD `{ sec = ..., usec = ... }` format.
    assert_eq!(
        parse_bsd_boottime(
            "{ sec = 1735000000, usec = 987654 } Tue Dec 24 00:26:40 2024\n",
            1735007200
        ),
        Some((1735000000, 7200))
    );

    // FreeBSD / OpenBSD host_id text normalization
    assert_eq!(
        parse_host_id_text("  550e8400-e29b-41d4-a716-446655440000\n").as_deref(),
        Some("550e8400-e29b-41d4-a716-446655440000")
    );
    assert_eq!(
        parse_host_id_text("00000000-0000-0000-0000-000000000000\n"),
        None
    );
    assert_eq!(parse_host_id_text("   \n"), None);

    // Windows CIM snapshot extracts MachineGuid `hostId` and `bootTime`, ignoring zero UUID.
    let win_with_id = r#"{"hostname":"win-app-01","hostId":"9f8c7b6a-5d4e-4321-89ab-cdef01234567","platform":"windows","platformVersion":"10.0.26100","kernelVersion":"26100","uptimeSeconds":3600,"bootTime":1735000000,"cpu":{"percentUsed":5.0,"cores":4},"memory":{"total":8589934592,"free":4294967296},"disks":[],"processes":[]}"#;
    let (_, metrics, _) =
        parse_windows_cim_snapshot(win_with_id).ok_or("expected windows snapshot")?;
    let hm = metrics.host_metrics.ok_or("host_metrics")?;
    assert_eq!(hm.host_id, "9f8c7b6a-5d4e-4321-89ab-cdef01234567");
    assert_eq!(hm.uptime_seconds, 3600);
    assert_eq!(hm.boot_time, 1_735_000_000);

    let win_zero_id = r#"{"hostname":"win-app-02","hostId":"00000000-0000-0000-0000-000000000000","platform":"windows","uptimeSeconds":10,"cpu":{"percentUsed":1.0,"cores":2},"memory":{"total":1024,"free":512},"disks":[],"processes":[]}"#;
    let (_, zero_metrics, _) =
        parse_windows_cim_snapshot(win_zero_id).ok_or("expected windows snapshot")?;
    assert_eq!(zero_metrics.host_metrics.ok_or("host_metrics")?.host_id, "");
    Ok(())
}

/// Regression tests for `#16624` (`R3-T8-15`):
/// 1. Windows PowerShell script captures full `Win32_Process` `CommandLine` + per-PID CPU%
///    without premature `-First 200` truncation, plus `Get-NetAdapterStatistics` & socket counts.
/// 2. macOS, FreeBSD, and OpenBSD `netstat -ibn` & `netstat -an` parsers populate `NetworkMetrics`.
/// 3. FreeBSD/OpenBSD `BsdCpuDeltaTracker` computes interval CPU utilization deltas rather than
///    lifetime since-boot averages.
#[test]
fn non_linux_portability_windows_processes_network_and_bsd_cpu_deltas() -> TestResult {
    // 1. Windows script invariants: real CommandLine, real CPU%, no premature -First 200 truncation,
    //    and Windows network metrics collection.
    assert!(WINDOWS_METRICS_PS_SCRIPT.contains("Win32_Process"));
    assert!(WINDOWS_METRICS_PS_SCRIPT.contains("CommandLine"));
    assert!(WINDOWS_METRICS_PS_SCRIPT.contains("Win32_PerfFormattedData_PerfProc_Process"));
    assert!(!WINDOWS_METRICS_PS_SCRIPT.contains("Select-Object -First 200"));
    assert!(WINDOWS_METRICS_PS_SCRIPT.contains("Get-NetAdapterStatistics"));
    assert!(WINDOWS_METRICS_PS_SCRIPT.contains("Get-NetTCPConnection"));
    assert!(WINDOWS_METRICS_PS_SCRIPT.contains("Get-NetUDPEndpoint"));

    // Snapshot with 205 processes (watched process at index 204 with real CommandLine & CPU%) + network.
    let mut proc_items = Vec::with_capacity(205);
    for idx in 1..=204 {
        proc_items.push(serde_json::json!({
            "pid": idx,
            "name": format!("svchost-{idx}.exe"),
            "command": format!(r"C:\Windows\System32\svchost.exe -k grp{idx}"),
            "memoryBytes": 1024_u64 * (205 - idx as u64),
            "threads": 4,
            "cpuPercent": 0.2
        }));
    }
    proc_items.push(serde_json::json!({
        "pid": 9001,
        "name": "postgres.exe",
        "command": r"C:\Program Files\PostgreSQL\16\bin\postgres.exe -D C:\pgdata",
        "memoryBytes": 1024,
        "threads": 12,
        "cpuPercent": 17.5
    }));
    let snapshot = serde_json::json!({
        "hostname": "win-db-01",
        "platform": "windows",
        "platformVersion": "10.0.20348",
        "kernelVersion": "20348",
        "uptimeSeconds": 900,
        "totalProcessCount": 205,
        "cpu": { "percentUsed": 22.0, "cores": 8 },
        "memory": { "total": 16_000_000_000_u64, "free": 8_000_000_000_u64 },
        "disks": [],
        "network": {
            "interfaces": [
                {
                    "interfaceName": "Ethernet0",
                    "bytesReceived": 100_000_u64,
                    "bytesSent": 50_000_u64,
                    "packetsReceived": 900_u64,
                    "packetsSent": 450_u64,
                    "errorsIn": 1_u64,
                    "errorsOut": 2_u64,
                    "dropsIn": 3_u64,
                    "dropsOut": 4_u64
                },
                {
                    "interfaceName": "lo0",
                    "bytesReceived": 999_999_u64,
                    "bytesSent": 999_999_u64,
                    "packetsReceived": 500_u64,
                    "packetsSent": 500_u64
                },
                {
                    "interfaceName": "Ethernet1",
                    "bytesReceived": 0_u64,
                    "bytesSent": 0_u64,
                    "packetsReceived": 0_u64,
                    "packetsSent": 0_u64
                }
            ],
            "connectionsEstablished": 18,
            "connectionsListen": 7,
            "connectionsTotal": 42
        },
        "processes": proc_items
    })
    .to_string();

    let (host, metrics, procs) =
        parse_windows_cim_snapshot(&snapshot).ok_or("expected windows snapshot")?;
    assert_eq!(host, "win-db-01");
    assert_eq!(
        metrics.host_metrics.as_ref().map(|h| h.num_processes),
        Some(205)
    );
    assert_eq!(procs.len(), 205);
    let watched = normalize_watched_processes(&WatchedProcesses {
        names: Vec::new(),
        commands: vec![r"C:\Program Files\PostgreSQL\16\bin\postgres.exe -D C:\pgdata".to_string()],
        pids: Vec::new(),
    });
    let selected = select_top_and_watched_processes(procs, Some(&watched), MAX_REPORTED_PROCESSES);
    let pg = selected
        .iter()
        .find(|p| p.pid == 9001)
        .ok_or("watched process beyond index 200 must be retained by CommandLine match")?;
    assert!(pg.command.contains(r"-D C:\pgdata"));
    assert!((pg.cpu_percent - 17.5).abs() < 1e-6);

    let win_net = metrics.network_metrics.ok_or("windows network_metrics")?;
    assert_eq!(win_net.interfaces.len(), 1);
    assert_eq!(win_net.interfaces[0].interface_name, "Ethernet0");
    assert_eq!(win_net.total_bytes_received, 100_000);
    assert_eq!(win_net.total_bytes_sent, 50_000);
    assert_eq!(win_net.interfaces[0].errors_in, 1);
    assert_eq!(win_net.interfaces[0].drops_out, 4);
    assert_eq!(win_net.connections_established, 18);
    assert_eq!(win_net.connections_listen, 7);
    assert_eq!(win_net.connections_total, 42);

    // 2. macOS `netstat -ibn` (includes blank Address row, IPv4 alias row, virtual lo0, idle en1*).
    let macos_netstat = "\
Name  Mtu   Network       Address            Ipkts Ierrs     Ibytes    Opkts Oerrs     Obytes  Coll
lo0   16384 <Link#1>                        12345     0    1000000    12345     0    1000000     0
en0   1500  <Link#6>      aa:bb:cc:dd:ee:ff 50000     2   40000000    40000     1   20000000     0
en0   1500  192.168.1     192.168.1.10      49000     -   39000000    39000     -   19000000     -
en1*  1500  <Link#7>      11:22:33:44:55:66     0     0          0        0     0          0     0
utun0 1380  <Link#12>                         300     0      24000      200     0      16000     0
";
    let mac_net = parse_bsd_netstat_interfaces(macos_netstat);
    assert_eq!(mac_net.interfaces.len(), 2);
    assert_eq!(mac_net.interfaces[0].interface_name, "en0");
    assert_eq!(mac_net.interfaces[0].bytes_received, 40_000_000);
    assert_eq!(mac_net.interfaces[0].bytes_sent, 20_000_000);
    assert_eq!(mac_net.interfaces[0].errors_in, 2);
    assert_eq!(mac_net.interfaces[0].errors_out, 1);
    assert_eq!(mac_net.interfaces[1].interface_name, "utun0");
    assert_eq!(mac_net.interfaces[1].bytes_received, 24_000);
    assert_eq!(mac_net.total_bytes_received, 40_024_000);
    assert_eq!(mac_net.total_bytes_sent, 20_016_000);

    // FreeBSD `netstat -ibn` (includes Idrop and Drop columns).
    let freebsd_netstat = "\
Name    Mtu Network       Address              Ipkts Ierrs Idrop     Ibytes    Opkts Oerrs     Obytes  Coll  Drop
vtnet0 1500 <Link#1>      52:54:00:12:34:56     1000     3     4     500000      800     1     250000     0     2
lo0   16384 <Link#2>                             500     0     0      50000      500     0      50000     0     0
";
    let fbsd_net = parse_bsd_netstat_interfaces(freebsd_netstat);
    assert_eq!(fbsd_net.interfaces.len(), 1);
    assert_eq!(fbsd_net.interfaces[0].interface_name, "vtnet0");
    assert_eq!(fbsd_net.interfaces[0].drops_in, 4);
    assert_eq!(fbsd_net.interfaces[0].drops_out, 2);
    assert_eq!(fbsd_net.total_packets_received, 1000);

    // `netstat -an` socket summary across tcp4/tcp6/udp4/udp6.
    let netstat_an = "\
Active Internet connections (including servers)
Proto Recv-Q Send-Q  Local Address          Foreign Address        (state)
tcp4       0      0  10.0.0.5.443           10.0.0.9.51234         ESTABLISHED
tcp6       0      0  *.8080                 *.*                    LISTEN
tcp4       0      0  127.0.0.1.5432         *.*                    LISTEN
tcp4       0      0  10.0.0.5.54321         10.0.0.8.443           TIME_WAIT
udp4       0      0  *.53                   *.*
udp6       0      0  *.123                  *.*
";
    assert_eq!(parse_bsd_netstat_sockets(netstat_an), (6, 1, 2));

    // 3. FreeBSD & OpenBSD delta `kern.cp_time` CPU tracking.
    let tracker = BsdCpuDeltaTracker::new();
    // Lifetime cumulative ticks: 10% busy since boot (1000 busy / 10000 total).
    let first = tracker
        .sample("700 100 150 50 9000", 4)
        .ok_or("first bsd sample")?;
    assert!((first.percent_used - 10.0).abs() < 1e-6);
    // Next 30s tick: CPU spiked to 80% busy (delta: user+600, nice+0, sys+150, intr+50, idle+200 -> 800/1000).
    let second = tracker
        .sample("1300 100 300 100 9200", 4)
        .ok_or("second bsd sample")?;
    assert!(
        (second.percent_used - 80.0).abs() < 1e-6,
        "expected 80% interval delta, got {}",
        second.percent_used
    );
    assert!((second.time_user_percent - 60.0).abs() < 1e-6);
    assert!((second.time_system_percent - 15.0).abs() < 1e-6);
    assert!((second.time_irq_percent - 5.0).abs() < 1e-6);
    assert!((second.time_idle_percent - 20.0).abs() < 1e-6);

    // OpenBSD 6-column format (`user,nice,sys,spin,intr,idle`) folds spin into sys.
    let obsd_tracker = BsdCpuDeltaTracker::new();
    let _ = obsd_tracker.sample("100,0,50,10,5,835", 2);
    let obsd_delta = obsd_tracker
        .sample("150,10,70,20,10,840", 2)
        .ok_or("openbsd delta")?;
    // Delta: user=50, nice=10, sys=(20+10)=30, intr=5, idle=5 -> total=100 -> 95% busy!
    assert!((obsd_delta.percent_used - 95.0).abs() < 1e-6);
    assert!((obsd_delta.time_system_percent - 30.0).abs() < 1e-6);

    // Counter reset (non-monotonic) falls back cleanly instead of panicking or returning garbage.
    let after_reset = obsd_tracker
        .sample("25,0,25,0,0,50", 2)
        .ok_or("reset fallback")?;
    assert!((after_reset.percent_used - 50.0).abs() < 1e-6);

    // Zero delta returns None from `bsd_cpu_metrics_from_delta`.
    let ticks = parse_bsd_cp_time_ticks("100 0 50 0 850").ok_or("ticks")?;
    assert!(bsd_cpu_metrics_from_delta(ticks, ticks, 2).is_none());
    Ok(())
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
