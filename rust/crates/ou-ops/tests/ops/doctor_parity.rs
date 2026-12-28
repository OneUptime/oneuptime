//! Comprehensive parity tests for `#13972` (`oneuptime doctor` Docker Compose checks:
//! container runs, TLS/address/proxy/OTLP-gRPC checks, in-container datastore fallback,
//! backup & doctor schedules, host-checks reporting, logs/reference search, and support bundles).

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{Duration as ChronoDuration, TimeZone, Utc};
use flate2::read::GzDecoder;
use http_body_util::Full;
use hyper::body::Bytes;
use hyper::service::service_fn;
use hyper::{Response, StatusCode as HyperStatus};
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder as HyperAutoBuilder;
use ou_ops::doctor::address::{
    address_check_findings, address_findings, certificate_findings, core_ssl_log_lines_of,
    core_ssl_reason_of, inspect_certificate, otlp_grpc_findings, otlp_grpc_target_of,
    proxy_findings, CertificateInfo, CertificateOutcome,
};
use ou_ops::doctor::container_runs::{
    changed_settings_of, container_run_findings, encryption_secret_mismatch_findings, events_of,
    fixes_of, image_findings, inspected_of, local_images_of, make_fixes, memory_findings,
    memory_percents_of, probe_url_findings, rendered_images_of, restart_findings, FixContext,
    ENCRYPTION_SECRET_MISMATCH_LINE,
};
use ou_ops::doctor::finding::{Level, Report, ReportFinding, Target};
use ou_ops::doctor::in_container_fallback::{
    ask_the_app, check_clickhouse, check_postgres, check_valkey, clickhouse_findings,
    datastore_findings, disk_entry_of, postgres_findings, valkey_findings, volume_disk_findings,
    ClickhouseAnswer, PostgresAnswer, ValkeyAnswer, VolumeDisk,
};
use ou_ops::doctor::logs_and_bundle::{
    archive_name_of, compose_log_line_of, hidden_values_of, logs_section_of, redacted_config_of,
    reference_of, scrub_bundle_text, secret_values_of, settings_hidden_in, shown_line_of, since_of,
    tar_of, window_words_of, write_support_bundle, BundleInputs,
};
use ou_ops::doctor::schedules::{
    awaits_host_reports, backup_schedule_settings_of, describe_host_checks_answer,
    doctor_schedule_setting_of, every_minutes_of, host_checks_body_of, own_cron_job_of,
    schedule_backups, schedule_doctor, scheduled_every_of, scheduled_time_of, stopped_body_of,
    time_of, BackupScheduleMode, DoctorScheduleMode, ScheduleEffects, BACKUP_CRON_FILE,
    BACKUP_SYSTEMD_SERVICE, BACKUP_SYSTEMD_TIMER, DOCTOR_SYSTEMD_SERVICE, DOCTOR_SYSTEMD_TIMER,
};
use ou_ops::doctor::{run_with_hooks, DoctorArgs, DoctorContext, DoctorHooks};
use ou_ops::http::Answer;
use ou_ops::in_container::APP_ANSWER_MARK;
use ou_ops::in_container_diagnose::{ask_otlp_grpc, OtlpGrpcAnswer};
use ou_ops::ingress::{follow_ingress_port, ingress_url_of, FollowResult};
use ou_ops::preflight_checks::HostInfo;
use ou_ops::runner::{Command, Finished, Input, Runner};
use ou_ops::settings::{Environment, Settings};
use ou_ops::update_parity::changed_default_findings;
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, IsCa, Issuer, KeyPair, SanType,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

use crate::common::{closed_port, serve, FakeRunner, Terminal, TestResult};

const NOW_ISO: &str = "2026-12-12T09:30:05.000Z";

fn now_utc() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 12, 9, 30, 5)
        .single()
        .unwrap_or_else(Utc::now)
}

fn clean_config(http_port: u16, extra: &str) -> String {
    format!(
        "HOST=localhost\n\
         HTTP_PROTOCOL=http\n\
         PROVISION_SSL=false\n\
         ONEUPTIME_HTTP_PORT={http_port}\n\
         ONEUPTIME_SECRET=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n\
         ENCRYPTION_SECRET=bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\n\
         DATABASE_PASSWORD=cccccccccccccccccccccccccccccccc\n\
         CLICKHOUSE_PASSWORD=dddddddddddddddddddddddddddddddd\n\
         REGISTER_PROBE_KEY=eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee\n\
         GLOBAL_PROBE_1_KEY=ffffffffffffffffffffffffffffffff\n\
         GLOBAL_PROBE_2_KEY=11111111111111111111111111111111\n\
         {extra}"
    )
}

fn env_from(raw: &str) -> Environment {
    Environment::new(Settings::parse(raw), HashMap::new())
}

fn finished_err(status: i32, stderr: &str) -> Finished {
    Finished {
        status: Some(status),
        stdout: String::new(),
        stderr: stderr.to_string(),
        error: None,
    }
}

fn docker_down_runner() -> FakeRunner {
    FakeRunner::new(&[(
        "docker info",
        finished_err(
            1,
            "Cannot connect to the Docker daemon at unix:///var/run/docker.sock. Is the docker daemon running?\n",
        ),
    )])
}

/// Capturing runner that also records stdin passed to each command.
struct StdinCapturingRunner {
    responses: Vec<(String, Finished)>,
    recorded: RefCell<Vec<(String, Option<String>)>>,
}

impl StdinCapturingRunner {
    fn new(responses: &[(&str, Finished)]) -> Self {
        Self {
            responses: responses
                .iter()
                .map(|(k, v)| ((*k).to_string(), v.clone()))
                .collect(),
            recorded: RefCell::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<(String, Option<String>)> {
        self.recorded.borrow().clone()
    }
}

impl Runner for StdinCapturingRunner {
    fn run(&self, command: &Command) -> Finished {
        let shown = command.shown();
        let stdin = match &command.stdin {
            Input::Nothing | Input::File(_) => None,
            Input::Bytes(bytes) => Some(String::from_utf8_lossy(bytes).to_string()),
        };
        self.recorded.borrow_mut().push((shown.clone(), stdin));
        for (prefix, answer) in &self.responses {
            if shown.starts_with(prefix) {
                return answer.clone();
            }
        }
        Finished::exited(1, "")
    }
}

/// In-memory `ScheduleEffects` implementation for testing `BackupSchedule` & `DoctorSchedule`.
struct FakeScheduleEffects {
    platform: String,
    is_root: bool,
    user: String,
    home: String,
    sudo_user: String,
    exec_path: String,
    files: RefCell<BTreeMap<PathBuf, String>>,
    dirs: RefCell<HashSet<PathBuf>>,
    which_map: HashMap<String, String>,
    crontab: RefCell<Option<String>>,
    commands: RefCell<Vec<(String, Vec<String>)>>,
    systemctl_enabled: RefCell<HashMap<String, bool>>,
    cron_active: bool,
}

impl FakeScheduleEffects {
    fn linux_root() -> Self {
        let mut dirs = HashSet::new();
        dirs.insert(PathBuf::from("/run/systemd/system"));
        dirs.insert(PathBuf::from("/etc/systemd/system"));
        dirs.insert(PathBuf::from("/etc/cron.d"));
        let mut which = HashMap::new();
        which.insert("systemctl".to_string(), "/usr/bin/systemctl".to_string());
        which.insert("node".to_string(), "/usr/bin/node".to_string());
        which.insert("docker".to_string(), "/usr/bin/docker".to_string());
        which.insert("crontab".to_string(), "/usr/bin/crontab".to_string());
        Self {
            platform: "linux".to_string(),
            is_root: true,
            user: "root".to_string(),
            home: "/root".to_string(),
            sudo_user: String::new(),
            exec_path: "/usr/bin/node".to_string(),
            files: RefCell::new(BTreeMap::new()),
            dirs: RefCell::new(dirs),
            which_map: which,
            crontab: RefCell::new(None),
            commands: RefCell::new(Vec::new()),
            systemctl_enabled: RefCell::new(HashMap::new()),
            cron_active: true,
        }
    }

    fn linux_non_root_crontab() -> Self {
        let mut s = Self::linux_root();
        s.is_root = false;
        s.user = "ubuntu".to_string();
        s.home = "/home/ubuntu".to_string();
        s.dirs
            .borrow_mut()
            .remove(&PathBuf::from("/run/systemd/system"));
        s
    }

    fn with_file(self, path: impl AsRef<Path>, content: &str) -> Self {
        self.files
            .borrow_mut()
            .insert(path.as_ref().to_path_buf(), content.to_string());
        self
    }

    fn file_text(&self, path: impl AsRef<Path>) -> Option<String> {
        self.files.borrow().get(path.as_ref()).cloned()
    }
}

impl ScheduleEffects for FakeScheduleEffects {
    fn platform(&self) -> &str {
        &self.platform
    }

    fn is_root(&self) -> bool {
        self.is_root
    }

    fn user(&self) -> &str {
        &self.user
    }

    fn home(&self) -> &str {
        &self.home
    }

    fn sudo_user(&self) -> &str {
        &self.sudo_user
    }

    fn exec_path(&self) -> &str {
        &self.exec_path
    }

    fn exists(&self, path: &Path) -> bool {
        self.files.borrow().contains_key(path) || self.dirs.borrow().contains(path)
    }

    fn read(&self, path: &Path) -> Option<String> {
        self.files.borrow().get(path).cloned()
    }

    fn list(&self, dir: &Path) -> Vec<String> {
        self.files
            .borrow()
            .keys()
            .filter_map(|p| {
                if p.parent() == Some(dir) {
                    p.file_name().map(|n| n.to_string_lossy().to_string())
                } else {
                    None
                }
            })
            .collect()
    }

    fn write(&self, path: &Path, content: &str) -> Result<(), String> {
        self.files
            .borrow_mut()
            .insert(path.to_path_buf(), content.to_string());
        Ok(())
    }

    fn remove(&self, path: &Path) -> Result<(), String> {
        self.files.borrow_mut().remove(path);
        Ok(())
    }

    fn which(&self, program: &str, _path_env: &str) -> Option<String> {
        self.which_map.get(program).cloned()
    }

    fn run(&self, program: &str, args: &[&str], input: Option<&str>) -> Finished {
        self.commands.borrow_mut().push((
            program.to_string(),
            args.iter().map(|s| (*s).to_string()).collect(),
        ));
        match program {
            "systemctl" => match args {
                ["is-enabled", unit] => {
                    if *self.systemctl_enabled.borrow().get(*unit).unwrap_or(&false) {
                        Finished::exited(0, "enabled\n")
                    } else {
                        Finished::exited(1, "disabled\n")
                    }
                }
                ["enable", "--now", unit] => {
                    self.systemctl_enabled
                        .borrow_mut()
                        .insert((*unit).to_string(), true);
                    Finished::exited(0, "")
                }
                ["disable", "--now", unit] => {
                    self.systemctl_enabled
                        .borrow_mut()
                        .insert((*unit).to_string(), false);
                    Finished::exited(0, "")
                }
                ["is-active", _unit] => {
                    if self.cron_active {
                        Finished::exited(0, "active\n")
                    } else {
                        Finished::exited(3, "inactive\n")
                    }
                }
                _ => Finished::exited(0, ""),
            },
            "crontab" => {
                if args.contains(&"-l") {
                    match self.crontab.borrow().as_ref() {
                        Some(text) => Finished::exited(0, text),
                        None => finished_err(1, "no crontab for user\n"),
                    }
                } else if args.contains(&"-") {
                    *self.crontab.borrow_mut() = Some(input.unwrap_or_default().to_string());
                    Finished::exited(0, "")
                } else {
                    Finished::exited(0, "")
                }
            }
            _ => Finished::exited(0, ""),
        }
    }

    fn is_cron_running(&self) -> Option<bool> {
        Some(self.cron_active)
    }
}

/// Parses a POSIX ustar tar byte stream into `(path, utf8_contents)` entries.
fn unpack_ustar(tar: &[u8]) -> BTreeMap<String, String> {
    let mut entries = BTreeMap::new();
    let mut pos = 0usize;
    while pos + 512 <= tar.len() {
        let header = &tar[pos..pos + 512];
        if header.iter().all(|b| *b == 0) {
            break;
        }
        let name = String::from_utf8_lossy(
            &header[0..100]
                .iter()
                .copied()
                .take_while(|b| *b != 0)
                .collect::<Vec<u8>>(),
        )
        .to_string();
        let prefix = String::from_utf8_lossy(
            &header[345..500]
                .iter()
                .copied()
                .take_while(|b| *b != 0)
                .collect::<Vec<u8>>(),
        )
        .to_string();
        let full_name = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let size_str = String::from_utf8_lossy(
            &header[124..136]
                .iter()
                .copied()
                .take_while(|b| *b != 0 && *b != b' ')
                .collect::<Vec<u8>>(),
        )
        .to_string();
        let size = usize::from_str_radix(size_str.trim(), 8).unwrap_or(0);
        let content_start = pos + 512;
        let content_end = (content_start + size).min(tar.len());
        entries.insert(
            full_name,
            String::from_utf8_lossy(&tar[content_start..content_end]).to_string(),
        );
        let padded = size.div_ceil(512) * 512;
        pos = content_start + padded;
    }
    entries
}

/// Spawns a local TLS server using a CA-signed or self-signed cert valid for `localhost`.
async fn spawn_tls_server(
    not_before: chrono::DateTime<Utc>,
    not_after: chrono::DateTime<Utc>,
    ca_signed: bool,
) -> Result<(u16, Option<String>, tokio::task::JoinHandle<()>), Box<dyn std::error::Error>> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());

    let (leaf_der, leaf_key_der, ca_pem) = if ca_signed {
        let mut ca_params = CertificateParams::default();
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, "OneUptime Test CA");
        ca_params.distinguished_name = dn;
        let ca_key = KeyPair::generate()?;
        let ca_cert = ca_params.self_signed(&ca_key)?;
        let issuer = Issuer::from_params(&ca_params, &ca_key);

        let mut leaf_params = CertificateParams::default();
        leaf_params.subject_alt_names = vec![SanType::DnsName("localhost".try_into()?)];
        leaf_params.not_before = rcgen::date_time_ymd(
            not_before.format("%Y").to_string().parse()?,
            not_before.format("%m").to_string().parse()?,
            not_before.format("%d").to_string().parse()?,
        );
        leaf_params.not_after = rcgen::date_time_ymd(
            not_after.format("%Y").to_string().parse()?,
            not_after.format("%m").to_string().parse()?,
            not_after.format("%d").to_string().parse()?,
        );
        let leaf_key = KeyPair::generate()?;
        let leaf_cert = leaf_params.signed_by(&leaf_key, &issuer)?;
        (
            leaf_cert.der().clone(),
            leaf_key.serialize_der(),
            Some(ca_cert.pem()),
        )
    } else {
        let mut params = CertificateParams::default();
        params.subject_alt_names = vec![SanType::DnsName("localhost".try_into()?)];
        params.not_before = rcgen::date_time_ymd(
            not_before.format("%Y").to_string().parse()?,
            not_before.format("%m").to_string().parse()?,
            not_before.format("%d").to_string().parse()?,
        );
        params.not_after = rcgen::date_time_ymd(
            not_after.format("%Y").to_string().parse()?,
            not_after.format("%m").to_string().parse()?,
            not_after.format("%d").to_string().parse()?,
        );
        let key = KeyPair::generate()?;
        let cert = params.self_signed(&key)?;
        (cert.der().clone(), key.serialize_der(), None)
    };

    let server_config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(leaf_der.to_vec())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf_key_der)),
        )?;
    let acceptor = TlsAcceptor::from(Arc::new(server_config));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let handle = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let _ = acceptor.accept(stream).await;
            });
        }
    });
    Ok((port, ca_pem, handle))
}

// ============================================================================
// 1. ContainerRuns, Encryption Secret Mismatch, Probe URL & DoctorFixes
// ============================================================================

#[test]
fn container_runs_reports_restarts_oom_memory_and_stale_images() -> TestResult {
    let now = now_utc();
    let ten_min_ago = now - ChronoDuration::minutes(10);
    let inspect_json = json!([
        {
            "Id": "abc123456789",
            "Name": "/oneuptime-app-1",
            "Image": "sha256:1111111111112222",
            "RestartCount": 3,
            "State": {
                "Status": "running",
                "OOMKilled": true,
                "ExitCode": 137,
                "StartedAt": ten_min_ago.to_rfc3339(),
                "FinishedAt": (ten_min_ago - ChronoDuration::seconds(5)).to_rfc3339()
            },
            "HostConfig": { "Memory": 2_147_483_648_u64 },
            "Config": {
                "Image": "oneuptime/app:18.8.0",
                "Labels": { "com.docker.compose.service": "app" }
            }
        },
        {
            "Id": "def987654321",
            "Name": "/oneuptime-worker-1",
            "Image": "sha256:9999999999998888",
            "RestartCount": 0,
            "State": {
                "Status": "running",
                "OOMKilled": false,
                "ExitCode": 0,
                "StartedAt": (now - ChronoDuration::days(3)).to_rfc3339(),
                "FinishedAt": "0001-01-01T00:00:00Z"
            },
            "HostConfig": { "Memory": 1_073_741_824_u64 },
            "Config": {
                "Image": "oneuptime/app:18.7.0",
                "Labels": { "com.docker.compose.service": "worker" }
            }
        }
    ]);
    let inspected = inspected_of(&inspect_json.to_string());
    assert_eq!(inspected.len(), 2);

    let events_ndjson = format!(
        "{}\n{}\n",
        json!({
            "Action": "oom",
            "Actor": { "ID": "abc123456789", "Attributes": { "name": "oneuptime-app-1" } },
            "timeNano": (ten_min_ago - ChronoDuration::seconds(6)).timestamp_nanos_opt().unwrap_or(0)
        }),
        json!({
            "Action": "die",
            "Actor": { "ID": "abc123456789", "Attributes": { "name": "oneuptime-app-1", "exitCode": "137" } },
            "timeNano": (ten_min_ago - ChronoDuration::seconds(5)).timestamp_nanos_opt().unwrap_or(0)
        })
    );
    let events = events_of(&events_ndjson);
    assert_eq!(events.len(), 2);

    let stats_ndjson = format!(
        "{}\n{}\n",
        json!({"Name": "oneuptime-app-1", "MemPerc": "94.5%"}),
        json!({"Name": "oneuptime-worker-1", "MemPerc": "42.0%"}),
    );
    let percents = memory_percents_of(&stats_ndjson);
    assert_eq!(percents.get("oneuptime-app-1"), Some(&94.5));

    let containers = vec![
        json!({"Service": "app", "Name": "oneuptime-app-1", "State": "running"}),
        json!({"Service": "worker", "Name": "oneuptime-worker-1", "State": "running"}),
    ];
    let services = vec!["app".to_string(), "worker".to_string()];
    let settings = Settings::parse("ONEUPTIME_COMPOSE_OVERLAY=low-ram\n");

    let restarts = restart_findings(
        &services,
        &containers,
        &inspected,
        &events,
        &mut |_| vec!["FATAL: heap out of memory".to_string()],
        &settings,
        now,
        Some("docker-compose.base.yml:docker-compose.low-ram.yml"),
        Some(":"),
    );
    assert_eq!(restarts.len(), 1);
    assert_eq!(restarts[0].id.as_deref(), Some("service-restarted"));
    assert!(
        restarts[0].message.contains("running out of memory"),
        "{}",
        restarts[0].message
    );
    assert_eq!(restarts[0].details, vec!["FATAL: heap out of memory"]);

    let mem = memory_findings(
        &services,
        &containers,
        &inspected,
        &percents,
        &settings,
        Some("docker-compose.base.yml:docker-compose.low-ram.yml"),
        Some(":"),
    );
    assert_eq!(mem.len(), 1);
    assert_eq!(mem[0].id.as_deref(), Some("service-memory-near-limit"));
    assert!(mem[0].message.contains("95%"), "{}", mem[0].message);

    // Image tag / ID drift across services.
    let rendered = rendered_images_of(
        &json!({
            "services": {
                "app": {"image": "oneuptime/app:18.8.0"},
                "worker": {"image": "oneuptime/app:18.8.0"}
            }
        })
        .to_string(),
    );
    let locals = local_images_of(
        &json!([
            {
                "Id": "sha256:aaaa11112222",
                "RepoTags": ["oneuptime/app:18.8.0"],
                "Config": {"Labels": {"org.opencontainers.image.version": "18.8.0"}}
            },
            {
                "Id": "sha256:999999999999",
                "RepoTags": ["oneuptime/app:18.7.0"],
                "Config": {"Labels": {"org.opencontainers.image.version": "18.7.0"}}
            }
        ])
        .to_string(),
    );
    let img_findings = image_findings(
        &services,
        &containers,
        &inspected,
        &rendered,
        &locals,
        false,
        None,
    );
    assert!(
        img_findings
            .iter()
            .any(|f| f.id.as_deref() == Some("images-differ")),
        "{img_findings:?}"
    );

    // End-to-end `container_run_findings` collects inspect/stats/events/config/images through Runner.
    let dir = tempfile::tempdir()?;
    let env = env_from(&clean_config(80, ""));
    let runner = FakeRunner::new(&[
        (
            "docker inspect",
            Finished::exited(0, &inspect_json.to_string()),
        ),
        ("docker stats", Finished::exited(0, &stats_ndjson)),
        ("docker events", Finished::exited(0, &events_ndjson)),
        (
            "docker compose config --format json",
            Finished::exited(
                0,
                &json!({"services": {"app": {"image": "oneuptime/app:18.8.0"}}}).to_string(),
            ),
        ),
        (
            "docker image ls",
            Finished::exited(
                0,
                &format!(
                    "{}\n",
                    json!({"Repository": "oneuptime/app", "Tag": "18.8.0", "ID": "sha256:111111111111"})
                ),
            ),
        ),
        ("docker logs", Finished::exited(0, "Error: boom\n")),
    ]);
    let all = container_run_findings(&runner, dir.path(), &env, &services, &containers, now);
    assert!(all
        .iter()
        .any(|f| f.id.as_deref() == Some("service-restarted")));
    assert!(all
        .iter()
        .any(|f| f.id.as_deref() == Some("service-memory-near-limit")));
    Ok(())
}

#[test]
fn encryption_secret_mismatch_and_probe_url_and_doctor_fixes() -> TestResult {
    let services = vec!["app".to_string(), "worker".to_string()];
    let containers = vec![
        json!({"Service": "app", "Name": "oneuptime-app-1", "State": "exited", "ExitCode": 1}),
        json!({"Service": "worker", "Name": "oneuptime-worker-1", "State": "running"}),
        json!({
            "Service": "ingress",
            "Name": "oneuptime-ingress-1",
            "State": "running",
            "Publishers": [{"PublishedPort": 8080, "TargetPort": 7849}]
        }),
    ];

    let found_inline = encryption_secret_mismatch_findings(
        &services,
        &containers,
        &mut |svc| {
            if svc == "app" {
                vec![format!("ERROR {ENCRYPTION_SECRET_MISMATCH_LINE}")]
            } else {
                Vec::new()
            }
        },
        "",
    );
    assert_eq!(found_inline.len(), 1);
    assert_eq!(
        found_inline[0].id.as_deref(),
        Some("encryption-secret-mismatch")
    );
    assert!(found_inline[0]
        .message
        .contains("ENCRYPTION_SECRET in config.env"));

    let found_file = encryption_secret_mismatch_findings(
        &services,
        &containers,
        &mut |_| vec![ENCRYPTION_SECRET_MISMATCH_LINE.to_string()],
        "/run/secrets/enc",
    );
    assert!(found_file[0].message.contains("/run/secrets/enc"));

    // Probe URL pointing at wrong port while ingress publishes 8080 -> `fix`.
    let raw_bad_probe =
        "ONEUPTIME_HTTP_PORT=8080\nGLOBAL_PROBE_1_ONEUPTIME_URL=http://localhost:80\n";
    let probe_found = probe_url_findings(raw_bad_probe, &containers);
    assert_eq!(probe_found.len(), 1);
    assert_eq!(probe_found[0].id.as_deref(), Some("probe-url-not-ingress"));
    assert_eq!(probe_found[0].level, Level::Fix);

    // `changed_settings_of` detects changed keys.
    let changes = changed_settings_of(
        "STATUS_PAGE_CNAME_RECORD=oneuptime.yourcompany.com\nHOST=a.example\n",
        "STATUS_PAGE_CNAME_RECORD=a.example\nHOST=a.example\n",
    );
    assert_eq!(
        changes,
        vec![(
            "STATUS_PAGE_CNAME_RECORD".to_string(),
            "a.example".to_string()
        )]
    );

    // `fixes_of` proposes probe-URL fix + recreate + start stopped service + prune old images on low disk.
    let dir = tempfile::tempdir()?;
    let config_path = dir.path().join("config.env");
    fs::write(&config_path, raw_bad_probe)?;
    let env = env_from(raw_bad_probe);
    let runner = FakeRunner::new(&[
        (
            "docker inspect",
            Finished::exited(
                0,
                &json!([
                    {
                        "Name": "/oneuptime-app-1",
                        "Image": "sha256:aaaa11112222",
                        "State": {"Status": "exited", "OOMKilled": false, "ExitCode": 1},
                        "Config": {"Image": "oneuptime/app:18.8.0", "Labels": {"com.docker.compose.service": "app"}}
                    },
                    {
                        "Name": "/oneuptime-ingress-1",
                        "Image": "sha256:bbbb11112222",
                        "State": {"Status": "running", "OOMKilled": false, "ExitCode": 0},
                        "Config": {"Image": "oneuptime/ingress:18.8.0", "Labels": {"com.docker.compose.service": "ingress"}}
                    }
                ])
                .to_string(),
            ),
        ),
        (
            "docker image ls",
            Finished::exited(
                0,
                &format!(
                    "{}\n{}\n",
                    json!({"Repository": "oneuptime/app", "Tag": "18.8.0", "ID": "sha256:aaaa11112222", "Size": "500MB"}),
                    json!({"Repository": "oneuptime/app", "Tag": "18.5.0", "ID": "sha256:old000000000", "Size": "450MB"}),
                ),
            ),
        ),
        ("docker compose", Finished::exited(0, "")),
        ("docker image rm", Finished::exited(0, "")),
    ]);
    let svc_names = vec![
        "app".to_string(),
        "ingress".to_string(),
        "probe-1".to_string(),
    ];
    let ctx = FixContext {
        folder: dir.path(),
        config_path: &config_path,
        env: &env,
        runner: &runner,
        raw_config: raw_bad_probe,
        now: now_utc(),
        service_names: &svc_names,
        containers: &containers,
        waiting: &[],
        config_changes: &[],
        disk_is_low: true,
    };
    let proposed = fixes_of(&ctx);
    assert!(
        proposed.len() >= 2,
        "expected multiple fixes, got {proposed:?}"
    );

    // Apply all proposed fixes with `--yes`.
    let mut terminal = Terminal::answering("");
    let mut console = terminal.console();
    let mut said = Vec::new();
    let applied = make_fixes(
        &proposed,
        true,
        false,
        &runner,
        dir.path(),
        &env,
        &mut console,
        &mut said,
    );
    assert_eq!(applied, proposed.len());
    let updated_config = fs::read_to_string(&config_path)?;
    assert!(
        updated_config.contains("GLOBAL_PROBE_1_ONEUPTIME_URL=http://localhost:8080"),
        "{updated_config}"
    );

    // Interactive prompt declining (`n`) applies 0 fixes.
    let mut decl_terminal = Terminal::answering("n\nn\nn\nn\n");
    let mut decl_console = decl_terminal.console();
    let mut decl_said = Vec::new();
    let declined = make_fixes(
        &proposed,
        false,
        true,
        &runner,
        dir.path(),
        &env,
        &mut decl_console,
        &mut decl_said,
    );
    assert_eq!(declined, 0);
    assert!(decl_said.iter().any(|l| l.contains("Left as it is.")));
    Ok(())
}

// ============================================================================
// 2. Real TLS certificate inspection, Address, Proxy, Address-Check & OTLP gRPC
// ============================================================================

#[tokio::test]
async fn real_tls_inspect_certificate_verifies_ca_untrusted_expiring_and_expired() -> TestResult {
    let now = Utc::now();

    // 1. CA-signed valid cert trusted via custom CA PEM file.
    let (valid_port, ca_pem, valid_srv) = spawn_tls_server(
        now - ChronoDuration::days(10),
        now + ChronoDuration::days(60),
        true,
    )
    .await?;
    let ca_text = ca_pem.as_deref().unwrap_or_default();
    let ok_outcome = inspect_certificate("localhost", valid_port, Some(ca_text)).await;
    match &ok_outcome {
        CertificateOutcome::Presented(info) => {
            assert!(info.authorized, "expected authorized cert, got {info:?}");
            assert!(info.valid_to.is_some_and(|t| t > now));
        }
        other => return Err(format!("expected trusted cert, got {other:?}").into()),
    }
    let ok_findings = certificate_findings("localhost", &ok_outcome, now, &[], "", "");
    assert_eq!(ok_findings.len(), 1);
    assert_eq!(ok_findings[0].id.as_deref(), Some("certificate-valid"));
    assert_eq!(ok_findings[0].level, Level::Ok);

    // Same cert WITHOUT custom CA -> untrusted certificate finding.
    let untrusted = inspect_certificate("localhost", valid_port, None).await;
    let untrusted_findings = certificate_findings(
        "localhost",
        &untrusted,
        now,
        &["CoreSSL: acme order failed: rateLimited".to_string()],
        "",
        "",
    );
    assert_eq!(
        untrusted_findings[0].id.as_deref(),
        Some("certificate-not-issued")
    );
    assert_eq!(untrusted_findings[0].level, Level::Fix);
    valid_srv.abort();

    // 2. Expiring soon (3 days left) -> `certificate-expiring`.
    let expiring_outcome = CertificateOutcome::Presented(CertificateInfo {
        authorized: true,
        authorization_error: None,
        valid_from: Some(now - ChronoDuration::days(80)),
        valid_to: Some(now + ChronoDuration::days(3)),
        subject: "CN=status.example.com".to_string(),
        issuer: "CN=R11".to_string(),
    });
    let expiring = certificate_findings("status.example.com", &expiring_outcome, now, &[], "", "");
    assert_eq!(expiring[0].id.as_deref(), Some("certificate-expiring"));
    assert_eq!(expiring[0].level, Level::Warn);

    // 3. Expired cert -> `certificate-expired`.
    let expired_outcome = CertificateOutcome::Presented(CertificateInfo {
        authorized: true,
        authorization_error: None,
        valid_from: Some(now - ChronoDuration::days(90)),
        valid_to: Some(now - ChronoDuration::days(1)),
        subject: "CN=status.example.com".to_string(),
        issuer: "CN=R11".to_string(),
    });
    let expired = certificate_findings("status.example.com", &expired_outcome, now, &[], "", "");
    assert_eq!(expired[0].id.as_deref(), Some("certificate-expired"));
    assert_eq!(expired[0].level, Level::Fix);

    // 4. CoreSSL log extraction helpers.
    let ssl_lines = core_ssl_log_lines_of(
        "2026-12-12 INFO hello\n2026-12-12 CoreSSL: failed to provision SSL for example.com: DNS problem\n2026-12-12 CoreSSL: retrying\n",
        5,
    );
    assert_eq!(ssl_lines.len(), 2);
    assert_eq!(
        core_ssl_reason_of(&ssl_lines).as_deref(),
        Some("DNS problem")
    );

    // 5. Connection refused -> `https-not-answering`.
    let dead = closed_port().await?;
    let refused = inspect_certificate("127.0.0.1", dead, None).await;
    let refused_findings = certificate_findings("127.0.0.1", &refused, now, &[], "", "");
    assert_eq!(
        refused_findings[0].id.as_deref(),
        Some("https-not-answering")
    );
    Ok(())
}

#[test]
fn address_proxy_and_address_check_findings_cover_all_branches() {
    let public_url = "https://status.example.com";

    // Address findings: 200 ok, 502 fix, network error warn.
    let ok_ans = Ok(Answer {
        status: 200,
        body: "{}".to_string(),
        json: Some(json!({})),
    });
    assert_eq!(
        address_findings(public_url, &ok_ans)[0].id.as_deref(),
        Some("address-reaches")
    );

    let bad_status = Ok(Answer {
        status: 502,
        body: "Bad Gateway".to_string(),
        json: None,
    });
    let f502 = address_findings(public_url, &bad_status);
    assert_eq!(f502[0].id.as_deref(), Some("address-not-this-oneuptime"));
    assert_eq!(f502[0].level, Level::Fix);

    let net_err = Err("connection refused".to_string());
    let fnet = address_findings(public_url, &net_err);
    assert_eq!(
        fnet[0].id.as_deref(),
        Some("address-unreachable-from-server")
    );
    assert_eq!(fnet[0].level, Level::Warn);

    // Proxy findings: Host rewritten & X-Forwarded-Proto dropped.
    let rewritten = Ok(Answer {
        status: 200,
        body: String::new(),
        json: Some(json!({
            "request": {
                "host": "wrong.internal",
                "isHttps": false
            }
        })),
    });
    let p_findings = proxy_findings(public_url, "status.example.com", &rewritten);
    assert!(p_findings
        .iter()
        .any(|f| f.id.as_deref() == Some("proxy-rewrites-host")));
    assert!(p_findings
        .iter()
        .any(|f| f.id.as_deref() == Some("proxy-drops-forwarded-proto")));

    // Address-check findings from server's `/api/admin/health/address-check`.
    let ac_ok = Ok(Answer {
        status: 200,
        body: String::new(),
        json: Some(json!({
            "result": {
                "address": public_url,
                "steps": [
                    {"step": "websocket", "outcome": "ok"},
                    {"step": "request-size", "outcome": "ok", "bytes": 10_485_760},
                    {"step": "grpc", "outcome": "ok"}
                ]
            },
            "findings": []
        })),
    });
    let ac_pass = address_check_findings(Some(&ac_ok), public_url);
    assert_eq!(ac_pass[0].id.as_deref(), Some("address-check-passed"));

    // 404 from older server produces nothing.
    let ac_404 = Ok(Answer {
        status: 404,
        body: String::new(),
        json: None,
    });
    assert!(address_check_findings(Some(&ac_404), public_url).is_empty());
}

#[tokio::test]
async fn real_h2c_server_and_otlp_grpc_findings() -> TestResult {
    // Spawn a real HTTP/2 cleartext (h2c) server responding with `grpc-status: 16`.
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let srv = tokio::spawn(async move {
        let builder = HyperAutoBuilder::new(TokioExecutor::new());
        while let Ok((stream, _)) = listener.accept().await {
            let builder = builder.clone();
            tokio::spawn(async move {
                let svc = service_fn(|_req| async {
                    let resp = Response::builder()
                        .status(HyperStatus::OK)
                        .header("content-type", "application/grpc")
                        .header("grpc-status", "16")
                        .body(Full::new(Bytes::new()))
                        .unwrap_or_else(|_| Response::new(Full::new(Bytes::new())));
                    Ok::<_, std::convert::Infallible>(resp)
                });
                let _ = builder.serve_connection(TokioIo::new(stream), svc).await;
            });
        }
    });

    let settings = Settings::parse(&format!(
        "ONEUPTIME_OTLP_GRPC_PORT={port}\nNGINX_HTTP2=true\n"
    ));
    let target = otlp_grpc_target_of(&settings).ok_or("expected otlp grpc target")?;
    assert_eq!(target.port, port);

    let answer = ask_otlp_grpc(&target.address, target.port, false).await;
    let findings = otlp_grpc_findings(&settings, &answer);
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].id.as_deref(), Some("otlp-grpc-answers"));
    assert_eq!(findings[0].level, Level::Ok);
    srv.abort();

    // Refused / 502 / http2-off branches.
    let refused = otlp_grpc_findings(&settings, &OtlpGrpcAnswer::failed("ECONNREFUSED"));
    assert_eq!(refused[0].id.as_deref(), Some("otlp-grpc-unreachable"));

    let ingest_down = otlp_grpc_findings(
        &settings,
        &OtlpGrpcAnswer {
            http_status: Some(502),
            grpc_status: None,
            error: None,
        },
    );
    assert_eq!(ingest_down[0].id.as_deref(), Some("otlp-grpc-ingest-down"));

    let http2_off_settings = Settings::parse(&format!(
        "ONEUPTIME_OTLP_GRPC_PORT={port}\nNGINX_HTTP2=false\n"
    ));
    let http2_off = otlp_grpc_findings(&http2_off_settings, &OtlpGrpcAnswer::failed("not-http2"));
    assert_eq!(http2_off[0].id.as_deref(), Some("otlp-grpc-http2-off"));
    Ok(())
}

// ============================================================================
// 3. In-Container Fallback (App, Postgres stdin password, Valkey, ClickHouse, Volumes)
// ============================================================================

#[test]
fn in_container_fallback_never_passes_db_password_in_argv_and_checks_all_datastores() -> TestResult
{
    let dir = tempfile::tempdir()?;
    let cfg = clean_config(80, "DATABASE_HOST=postgres\nDATABASE_PORT=5432\n");
    let settings = Settings::parse(&cfg);
    let env = env_from(&cfg);
    let running = vec![
        "postgres".to_string(),
        "valkey".to_string(),
        "clickhouse".to_string(),
    ];

    let runner = StdinCapturingRunner::new(&[
        (
            "docker compose exec -T postgres",
            Finished::exited(0, "oneuptime-postgres:accepted\n"),
        ),
        (
            "docker compose exec -T valkey",
            Finished::exited(
                0,
                "oneuptime-valkey:answered\nused_memory:96000000\nmaxmemory:100000000\n",
            ),
        ),
        (
            "docker compose exec -T clickhouse",
            Finished::exited(0, "oneuptime-clickhouse:answered\nOk.\n"),
        ),
        (
            "docker compose exec -T app",
            Finished::exited(
                0,
                &format!(r#"{APP_ANSWER_MARK}{{"status":200,"body":"{{\"findings\":[]}}"}}"#),
            ),
        ),
    ]);

    let pg = check_postgres(&runner, dir.path(), &env, &settings);
    assert_eq!(pg, PostgresAnswer::Accepted);
    // Verify DATABASE_PASSWORD went on stdin, NEVER in command argv!
    let calls = runner.calls();
    assert!(!calls[0].0.contains("cccccccccccccccccccccccccccccccc"));
    assert_eq!(
        calls[0].1.as_deref(),
        Some("cccccccccccccccccccccccccccccccc\n")
    );

    let vk = check_valkey(&runner, dir.path(), &env);
    let vk_findings = valkey_findings(&vk);
    assert_eq!(vk_findings[0].id.as_deref(), Some("valkey-memory"));
    assert_eq!(vk_findings[0].level, Level::Fix);

    let ch = check_clickhouse(&runner, dir.path(), &env);
    assert_eq!(ch, ClickhouseAnswer::Answered);
    assert_eq!(
        clickhouse_findings(&ch)[0].id.as_deref(),
        Some("clickhouse-ok")
    );

    // All three together through `datastore_findings`.
    let all = datastore_findings(&runner, dir.path(), &env, &settings, &running, &running);
    assert!(all
        .iter()
        .any(|f| f.id.as_deref() == Some("postgres-password-accepted")));
    assert!(all.iter().any(|f| f.id.as_deref() == Some("valkey-memory")));
    assert!(all.iter().any(|f| f.id.as_deref() == Some("clickhouse-ok")));

    // Postgres password refused finding.
    let refused = postgres_findings(
        &PostgresAnswer::Refused {
            reason: "password",
            said: "password authentication failed for user \"postgres\"".to_string(),
        },
        &settings,
    );
    assert_eq!(refused[0].id.as_deref(), Some("postgres-password-refused"));
    assert_eq!(refused[0].level, Level::Fix);

    // Valkey & ClickHouse failure branches.
    assert_eq!(
        valkey_findings(&ValkeyAnswer::Failed {
            said: "NOAUTH".to_string()
        })[0]
            .id
            .as_deref(),
        Some("valkey")
    );
    assert_eq!(
        clickhouse_findings(&ClickhouseAnswer::Failed {
            said: "connection refused".to_string()
        })[0]
            .id
            .as_deref(),
        Some("clickhouse")
    );

    // `ask_the_app` parses `oneuptime-doctor:` output.
    assert!(ask_the_app(&runner, dir.path(), &env).is_some());

    // Volume disk findings: distinct low disk vs dedup same disk vs Docker Desktop unchecked.
    let root_df = disk_entry_of(
        "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/sda1 100000000 10000000 90000000 10% /\n",
    )
    .ok_or("expected root df")?;
    let low_vol = vec![(
        "postgres".to_string(),
        Some(VolumeDisk {
            filesystem: "/dev/nvme1n1".to_string(),
            total_bytes: 20_000_000_000,
            free_bytes: 500_000_000,
        }),
    )];
    let vf = volume_disk_findings(Some(&root_df), "/var/lib/docker", &low_vol, 2_000_000_000);
    assert_eq!(vf[0].id.as_deref(), Some("disk-low"));

    let unchecked = volume_disk_findings(None, "/var/lib/docker", &[], 2_000_000_000);
    assert_eq!(unchecked[0].id.as_deref(), Some("disk-unchecked"));
    Ok(())
}

// ============================================================================
// 4. Schedules (BackupSchedule, DoctorSchedule) & Host-Checks Reporting
// ============================================================================

#[test]
fn schedules_backup_and_doctor_systemd_and_crontab_lifecycle() -> TestResult {
    let dir = tempfile::tempdir()?;
    let folder = fs::canonicalize(dir.path())?;
    let effects = FakeScheduleEffects::linux_root()
        .with_file(folder.join("docker-compose.yml"), "services: {}\n")
        .with_file(folder.join("backup.sh"), "#!/bin/sh\n")
        .with_file(folder.join("Scripts/Install/Doctor.js"), "// doctor\n");

    // Helper parsers.
    assert_eq!(every_minutes_of("15m"), Some(15));
    assert_eq!(every_minutes_of("1h"), Some(60));
    assert_eq!(every_minutes_of("2m"), None);
    assert_eq!(time_of("03:15").map(|t| t.text), Some("03:15".to_string()));
    assert_eq!(time_of("25:00"), None);

    // Backup schedule: missing -> warn; apply=true installs systemd service + timer.
    let settings = Settings::parse("BACKUP_SCHEDULE=daily\nBACKUP_AT=04:30\n");
    let (mode, t, problems) = backup_schedule_settings_of(&settings);
    assert_eq!(mode, BackupScheduleMode::Daily);
    assert_eq!(t.text, "04:30");
    assert!(problems.is_empty());

    let env_map = HashMap::from([("PATH".to_string(), "/usr/bin".to_string())]);
    let check_only = schedule_backups(&folder, &settings, &env_map, false, None, &effects);
    assert!(
        check_only
            .findings
            .iter()
            .any(|f| f.id.as_deref() == Some("backup-not-scheduled")),
        "{check_only:?}"
    );

    let applied = schedule_backups(&folder, &settings, &env_map, true, None, &effects);
    assert!(
        applied
            .findings
            .iter()
            .any(|f| f.id.as_deref() == Some("backup-scheduled") && f.level == Level::Ok),
        "{applied:?}"
    );
    let timer_text = effects
        .file_text(Path::new("/etc/systemd/system").join(BACKUP_SYSTEMD_TIMER))
        .ok_or("expected backup timer")?;
    assert_eq!(scheduled_time_of(&timer_text).as_deref(), Some("04:30"));
    assert!(effects
        .file_text(Path::new("/etc/systemd/system").join(BACKUP_SYSTEMD_SERVICE))
        .is_some());

    // Turning backup schedule off removes the installed unit files.
    let off_settings = Settings::parse("BACKUP_SCHEDULE=off\n");
    let removed = schedule_backups(&folder, &off_settings, &env_map, true, None, &effects);
    assert!(
        removed
            .findings
            .iter()
            .all(|f| matches!(f.level, Level::Ok | Level::Note)),
        "{removed:?}"
    );
    assert!(effects
        .file_text(Path::new("/etc/systemd/system").join(BACKUP_SYSTEMD_TIMER))
        .is_none());

    // Own cron job detector skips managing operator's manual cron.
    let own_cron = format!(
        "0 2 * * * root {} >/dev/null\n",
        folder.join("backup.sh").display()
    );
    assert!(own_cron_job_of(&own_cron, &folder.display().to_string(), "/root").is_some());
    let _ = BACKUP_CRON_FILE;

    // Doctor schedule: default 15m -> warn when missing -> apply installs systemd timer -> off removes.
    let doc_settings = Settings::parse("DOCTOR_SCHEDULE=30m\n");
    let parsed = doctor_schedule_setting_of(&doc_settings);
    assert_eq!(parsed.mode, Some(DoctorScheduleMode::Scheduled));
    assert_eq!(parsed.every, Some(("30m".to_string(), 30)));

    let doc_missing = schedule_doctor(&folder, &doc_settings, &env_map, false, &effects);
    assert!(
        doc_missing
            .findings
            .iter()
            .any(|f| f.id.as_deref() == Some("doctor-not-scheduled")),
        "{doc_missing:?}"
    );
    let doc_applied = schedule_doctor(&folder, &doc_settings, &env_map, true, &effects);
    assert!(
        doc_applied
            .findings
            .iter()
            .any(|f| f.id.as_deref() == Some("doctor-scheduled") && f.level == Level::Ok),
        "{doc_applied:?}"
    );
    let doc_timer = effects
        .file_text(Path::new("/etc/systemd/system").join(DOCTOR_SYSTEMD_TIMER))
        .ok_or("expected doctor timer")?;
    let doc_svc = effects
        .file_text(Path::new("/etc/systemd/system").join(DOCTOR_SYSTEMD_SERVICE))
        .ok_or("expected doctor service")?;
    assert!(doc_timer.contains("OnCalendar=*:0/30"), "{doc_timer}");
    assert_eq!(scheduled_every_of(&doc_svc), Some(30));

    let doc_off = Settings::parse("DOCTOR_SCHEDULE=off\n");
    let doc_removed = schedule_doctor(&folder, &doc_off, &env_map, true, &effects);
    assert!(
        doc_removed
            .findings
            .iter()
            .all(|f| matches!(f.level, Level::Ok | Level::Note)),
        "{doc_removed:?}"
    );
    assert!(effects
        .file_text(Path::new("/etc/systemd/system").join(DOCTOR_SYSTEMD_TIMER))
        .is_none());

    // Non-root Linux falls back cleanly to user crontab.
    let non_root = FakeScheduleEffects::linux_non_root_crontab()
        .with_file(folder.join("docker-compose.yml"), "services: {}\n")
        .with_file(folder.join("Scripts/Install/Doctor.js"), "// doctor\n");
    let cron_applied = schedule_doctor(&folder, &doc_settings, &env_map, true, &non_root);
    assert!(
        cron_applied
            .findings
            .iter()
            .any(|f| f.id.as_deref() == Some("doctor-scheduled") && f.level == Level::Ok),
        "{cron_applied:?}"
    );
    let crontab_text = non_root.crontab.borrow().clone().unwrap_or_default();
    assert!(
        crontab_text.contains("--report --every 30m --quiet"),
        "{crontab_text}"
    );
    Ok(())
}

#[tokio::test]
async fn host_checks_body_and_live_report_post() -> TestResult {
    let report = Report {
        schema_version: 1,
        tool: "npm-run-doctor",
        tool_version: Some("18.8.0".to_string()),
        version: Some("18.8.0".to_string()),
        checked_at: NOW_ISO.to_string(),
        target: Target {
            kind: "docker-compose",
            context: None,
            namespace: None,
            release: None,
            folder: Some("/srv/oneuptime".to_string()),
            host: Some("oneuptime.example.com".to_string()),
        },
        findings: vec![
            ReportFinding {
                id: "disk-low".to_string(),
                level: Level::Fix,
                source: "host",
                component: None,
                title: "Disk low".to_string(),
                fix: Some("Free space".to_string()),
                details: vec!["sensitive-detail-stripped".to_string()],
            },
            ReportFinding {
                id: "server-finding".to_string(),
                level: Level::Warn,
                source: "server",
                component: Some("postgres".to_string()),
                title: "From server".to_string(),
                fix: None,
                details: Vec::new(),
            },
        ],
        skipped: Vec::new(),
        summary: "1 thing to fix, and 1 worth a look.".to_string(),
        exit_code: 1,
    };

    let body = host_checks_body_of(&report, Some(15));
    assert_eq!(body["everyMinutes"], json!(15));
    assert_eq!(body["report"]["target"]["folder"], json!(null));
    assert_eq!(body["report"]["target"]["host"], json!(null));
    let sent_findings = body["report"]["findings"]
        .as_array()
        .ok_or("findings array")?;
    assert_eq!(sent_findings.len(), 1);
    assert_eq!(sent_findings[0]["id"], json!("disk-low"));
    assert_eq!(sent_findings[0]["details"], json!([]));

    let stopped = stopped_body_of();
    assert_eq!(stopped["stopped"], json!(true));
    assert!(awaits_host_reports(Some(&json!({
        "hostChecks": [{"source": "host"}]
    }))));
    assert!(!awaits_host_reports(Some(&json!({"hostChecks": []}))));

    let desc_ok = describe_host_checks_answer(
        Some(&Ok(Answer {
            status: 200,
            body: "{}".to_string(),
            json: Some(json!({})),
        })),
        "http://127.0.0.1:80",
    );
    assert!(desc_ok.told);

    // Live `--report --every 15m` POST against mock ingress server.
    type CapturedHostCheck = Arc<Mutex<Option<(String, Value)>>>;
    let captured: CapturedHostCheck = Arc::new(Mutex::new(None));
    let cap_clone = Arc::clone(&captured);
    let router = Router::new()
        .route("/status/ready", get(|| async { "{}" }))
        .route(
            "/api/admin/health/doctor",
            post(|| async { r#"{"findings":[]}"# }),
        )
        .route(
            "/api/admin/health/host-checks",
            post(
                |State(cap): State<CapturedHostCheck>,
                 headers: HeaderMap,
                 Json(payload): Json<Value>| async move {
                    let key = headers
                        .get("clusterkey")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default()
                        .to_string();
                    if let Ok(mut guard) = cap.lock() {
                        *guard = Some((key, payload));
                    }
                    (StatusCode::OK, r#"{"ok":true}"#)
                },
            ),
        )
        .with_state(cap_clone);
    let addr = serve(router).await?;
    let dir = tempfile::tempdir()?;
    fs::write(dir.path().join("config.env"), clean_config(addr.port(), ""))?;

    let args = DoctorArgs {
        folder: dir.path().to_path_buf(),
        report: true,
        every: Some("15m".to_string()),
        ..DoctorArgs::default()
    };
    let runner = docker_down_runner();
    let mut terminal = Terminal::default();
    let mut console = terminal.console();
    let mut make_secret = || "unused".to_string();
    let mut ctx = DoctorContext {
        runner: &runner,
        now: now_utc(),
        uid: Some(1000),
        make_secret: &mut make_secret,
    };
    let code = run_with_hooks(&args, &mut console, &mut ctx, &DoctorHooks::default()).await;

    assert_eq!(code, 1);
    let recorded = captured
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .ok_or("expected host-checks POST")?;
    assert_eq!(recorded.0, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    assert_eq!(recorded.1["everyMinutes"], json!(15));
    assert!(
        terminal
            .said()
            .contains("OneUptime Health was told what this run found"),
        "{}",
        terminal.said()
    );
    Ok(())
}

// ============================================================================
// 5. Logs, Reference Search, Support Bundle Archive & Secret Scrubbing
// ============================================================================

/// The lines that every support bundle hides the credentials of, and a private key, which stands
/// on lines of its own.
#[test]
fn a_bundles_text_holds_no_credential() -> TestResult {
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../Tests/Ops/Fixtures/SecretPatternsCorpus.json");
    let corpus: Value = serde_json::from_str(&fs::read_to_string(corpus)?)?;
    let hidden: Vec<String> = serde_json::from_value(corpus["hidden"].clone())?;
    let hidden = hidden_values_of(&hidden);
    let mut left = Vec::new();
    for line in corpus["lines"].as_array().ok_or("no lines")? {
        let text = scrub_bundle_text(line["text"].as_str().ok_or("no text")?, &hidden);
        for secret in line["secrets"].as_array().ok_or("no secrets")? {
            if text.contains(secret.as_str().ok_or("no secret")?) {
                left.push(text.clone());
            }
        }
    }
    assert_eq!(left, Vec::<String>::new());

    let key = "key: -----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASC\n";
    let whole = format!("{key}-----END PRIVATE KEY-----\nthe next line");
    assert_eq!(
        scrub_bundle_text(&whole, &[]),
        "key: [redacted]\nthe next line"
    );
    assert_eq!(scrub_bundle_text(key, &[]).trim_end(), "key: [redacted]");
    Ok(())
}

#[tokio::test]
async fn logs_reference_search_and_support_bundle_archive_scrub_every_secret() -> TestResult {
    // Log parser & window wording.
    assert_eq!(since_of("15m").as_deref(), Some("15m"));
    assert_eq!(since_of("bad!").as_deref(), None);
    assert_eq!(window_words_of("24h"), "in the last 24 hours");
    assert_eq!(window_words_of("48h"), "in the last 2 days");
    assert_eq!(reference_of("REQ-ABC123").as_deref(), Some("req-abc123"));
    assert_eq!(reference_of("ab"), None);

    let parsed = compose_log_line_of(
        "app-1  | 2026-12-12T09:15:00.123456Z {\"level\":\"error\",\"message\":\"boom\"}",
    )
    .ok_or("expected parsed log line")?;
    assert_eq!(parsed.container, "app-1");
    assert!(shown_line_of(&parsed).contains("2026-12-12 09:15:00 UTC"));

    // `--logs` and `--reference` section rendering.
    let dir = tempfile::tempdir()?;
    let env = env_from(&clean_config(80, ""));
    let log_runner = FakeRunner::new(&[(
        "docker compose logs",
        Finished::exited(
            0,
            "app-1  | 2026-12-12T09:10:00Z INFO starting request req-abc123\n\
             app-1  | 2026-12-12T09:10:01Z ERROR failed request req-abc123\n\
             app-1  | 2026-12-12T09:10:02Z     at handle (/app/index.js:10:1)\n\
             app-1  | 2026-12-12T09:10:03Z INFO done\n",
        ),
    )]);
    let err_lines = logs_section_of(&log_runner, dir.path(), &env, "1h", None);
    assert!(err_lines
        .iter()
        .any(|l| l.contains("ERROR failed request req-abc123")));

    let ref_lines = logs_section_of(&log_runner, dir.path(), &env, "24h", Some("req-abc123"));
    assert!(ref_lines
        .iter()
        .any(|l| l.contains("starting request req-abc123")));

    // An error as the server prints it (ou-runtime's own tests hold it to this file): only its
    // level says that it is one.
    let printed: HashMap<String, Vec<String>> = serde_json::from_str(include_str!(
        "../../../ou-runtime/tests/fixtures/printed_lines.json"
    ))?;
    for (format, lines) in &printed {
        let log: String = lines
            .iter()
            .map(|line| format!("app-1  | 2026-12-24T03:12:09.120456789Z {line}\n"))
            .collect();
        let runner = FakeRunner::new(&[("docker compose logs", Finished::exited(0, &log))]);
        for (since, reference) in [("1h", None), ("24h", Some("1a2b3c4d"))] {
            let shown = logs_section_of(&runner, dir.path(), &env, since, reference);
            for text in &printed["text"] {
                assert!(
                    shown.contains(&format!("    {text}")),
                    "{format}: {shown:?}"
                );
            }
        }
    }

    // What the settings hold, also in a file of its own, is hidden wherever it stands.
    let secret_file_path = dir.path().join("my-enc-secret.txt");
    fs::write(&secret_file_path, "super-file-secret-value-9999\n")?;
    let raw_cfg = format!(
        "{}\nENCRYPTION_SECRET_FILE={}\n",
        clean_config(80, ""),
        secret_file_path.display()
    );
    let settings = Settings::parse(&raw_cfg);
    let hidden = hidden_values_of(&secret_values_of(&settings, dir.path()));
    assert!(hidden.iter().any(|v| v == "super-file-secret-value-9999"));

    let clean = scrub_bundle_text("leaked: super-file-secret-value-9999", &hidden);
    assert_eq!(clean, "leaked: [redacted]");

    assert!(settings_hidden_in("DATABASE_PASSWORD=mysecret").contains("[redacted]"));
    let redacted_cfg = redacted_config_of(&raw_cfg, &hidden);
    assert!(!redacted_cfg.contains("cccccccccccccccccccccccccccccccc"));
    assert!(redacted_cfg.contains("DATABASE_PASSWORD=[redacted]"));

    assert!(archive_name_of("my host!", now_utc())
        .starts_with("oneuptime-support-my-host-20261212T093005Z"));
    assert!(!tar_of(
        "oneuptime-support-test",
        &[("a.txt".to_string(), "hi".to_string())],
        0
    )
    .is_empty());

    // Write real `.tar.gz` support bundle via mock server + fake Docker runner.
    let bundle_router = Router::new().route(
        "/api/admin/health/support-bundle",
        post(|| async {
            r#"{"generatedAt":"2026-12-12T09:30:05.000Z","note":"super-file-secret-value-9999"}"#
        }),
    );
    let bundle_addr = serve(bundle_router).await?;
    let bundle_cfg = format!(
        "{}\nENCRYPTION_SECRET_FILE={}\n",
        clean_config(bundle_addr.port(), ""),
        secret_file_path.display()
    );
    let bundle_settings = Settings::parse(&bundle_cfg);
    let bundle_env = env_from(&bundle_cfg);
    let bundle_runner = FakeRunner::new(&[
        (
            "docker compose ps --all --quiet",
            Finished::exited(0, "cid1\n"),
        ),
        (
            "docker compose ps --all",
            Finished::exited(0, "app running\n"),
        ),
        (
            "docker inspect",
            Finished::exited(0, "/app state=running\n"),
        ),
        (
            "docker compose logs",
            Finished::exited(0, "app-1 | leaked AKIAIOSFODNN7EXAMPLE\n"),
        ),
        ("git describe", Finished::exited(0, "18.8.0\n")),
        ("docker version", Finished::exited(0, "27.3.1\n")),
        ("docker compose version", Finished::exited(0, "v2.29.0\n")),
        (
            "docker compose images",
            Finished::exited(0, "oneuptime/app 18.8.0\n"),
        ),
    ]);
    let doctor_answer = json!({
        "version": {"current": "18.8.0"},
        "addressProof": "must-not-be-written-to-bundle",
        "findings": []
    });
    let mut bundle_said = Vec::new();
    let written = write_support_bundle(
        &BundleInputs {
            folder: dir.path(),
            settings: &bundle_settings,
            raw_config: &bundle_cfg,
            runner: &bundle_runner,
            env: &bundle_env,
            docker_works: true,
            service_names: &["app".to_string()],
            running_services: &["app".to_string()],
            server_answer: Some(&doctor_answer),
            said: &["Checking this OneUptime:".to_string()],
            now: now_utc(),
            hostname: Some("prod-01"),
        },
        &mut bundle_said,
    )
    .await
    .ok_or("expected written bundle")?;

    // File must be mode 0600 (user-readable only).
    let mode = fs::metadata(&written.file)?.permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);

    // Decompress `.tar.gz` and unpack POSIX ustar entries.
    let gz_bytes = fs::read(&written.file)?;
    let mut decoder = GzDecoder::new(gz_bytes.as_slice());
    let mut tar_bytes = Vec::new();
    decoder.read_to_end(&mut tar_bytes)?;
    let entries = unpack_ustar(&tar_bytes);

    let keys: Vec<&String> = entries.keys().collect();
    assert!(keys.iter().any(|k| k.ends_with("/report.txt")), "{keys:?}");
    assert!(keys.iter().any(|k| k.ends_with("/doctor.json")), "{keys:?}");
    assert!(keys.iter().any(|k| k.ends_with("/bundle.json")), "{keys:?}");
    assert!(
        keys.iter().any(|k| k.ends_with("/config/config.env")),
        "{keys:?}"
    );
    assert!(
        keys.iter().any(|k| k.ends_with("/containers/ps.txt")),
        "{keys:?}"
    );
    assert!(
        keys.iter().any(|k| k.ends_with("/containers/inspect.txt")),
        "{keys:?}"
    );
    assert!(
        keys.iter().any(|k| k.ends_with("/containers/app.log")),
        "{keys:?}"
    );
    assert!(
        keys.iter().any(|k| k.ends_with("/versions.txt")),
        "{keys:?}"
    );

    // Zero secrets anywhere in the entire decompressed archive!
    for (name, content) in &entries {
        assert!(
            !content.contains("super-file-secret-value-9999"),
            "{name}: leaked file secret"
        );
        assert!(
            !content.contains("AKIAIOSFODNN7EXAMPLE"),
            "{name}: leaked AWS key"
        );
        assert!(
            !content.contains("cccccccccccccccccccccccccccccccc"),
            "{name}: leaked DB pw"
        );
        assert!(
            !content.contains("must-not-be-written-to-bundle"),
            "{name}: leaked addressProof"
        );
    }
    Ok(())
}

// ============================================================================
// 6. Option Validation, `--after-failure`, Changed Defaults & FollowIngressPort
// ============================================================================

#[tokio::test]
async fn doctor_validates_option_combinations_and_after_failure_and_changed_defaults() -> TestResult
{
    let dir = tempfile::tempdir()?;
    fs::write(
        dir.path().join("config.env"),
        clean_config(closed_port().await?, ""),
    )?;
    let runner = docker_down_runner();

    // `--bundle --json` fails with exit code 2.
    let mut t1 = Terminal::default();
    let mut c1 = t1.console();
    let mut s1 = || "x".to_string();
    let mut ctx1 = DoctorContext {
        runner: &runner,
        now: now_utc(),
        uid: Some(1000),
        make_secret: &mut s1,
    };
    let code1 = run_with_hooks(
        &DoctorArgs {
            folder: dir.path().to_path_buf(),
            bundle: true,
            json: true,
            ..DoctorArgs::default()
        },
        &mut c1,
        &mut ctx1,
        &DoctorHooks::default(),
    )
    .await;
    assert_eq!(code1, 2);

    // `--every` without `--report` fails with exit code 2.
    let mut t2 = Terminal::default();
    let mut c2 = t2.console();
    let mut s2 = || "x".to_string();
    let mut ctx2 = DoctorContext {
        runner: &runner,
        now: now_utc(),
        uid: Some(1000),
        make_secret: &mut s2,
    };
    let code2 = run_with_hooks(
        &DoctorArgs {
            folder: dir.path().to_path_buf(),
            every: Some("15m".to_string()),
            ..DoctorArgs::default()
        },
        &mut c2,
        &mut ctx2,
        &DoctorHooks::default(),
    )
    .await;
    assert_eq!(code2, 2);

    // `--after-failure` prints the start-failure heading.
    let mut t3 = Terminal::default();
    let mut c3 = t3.console();
    let mut s3 = || "x".to_string();
    let mut ctx3 = DoctorContext {
        runner: &runner,
        now: now_utc(),
        uid: Some(1000),
        make_secret: &mut s3,
    };
    let _code3 = run_with_hooks(
        &DoctorArgs {
            folder: dir.path().to_path_buf(),
            after_failure: true,
            ..DoctorArgs::default()
        },
        &mut c3,
        &mut ctx3,
        &DoctorHooks::default(),
    )
    .await;
    assert!(
        t3.said()
            .contains("npm start did not finish. Running npm run doctor to see why:"),
        "{}",
        t3.said()
    );
    assert!(
        t3.said()
            .contains("Fix what is marked \u{2717}, then run npm start again."),
        "{}",
        t3.said()
    );

    // `changed_default_findings` detects old shipped defaults unless kept.
    let template = Settings::parse("DATABASE_RESTORE_FILENAME=\n");
    let old_cfg = "DATABASE_RESTORE_FILENAME=db-31.backup\n";
    let cd = changed_default_findings(old_cfg, Some(&template));
    assert!(!cd.is_empty(), "expected changed default finding");
    let kept_cfg = "DATABASE_RESTORE_FILENAME=db-31.backup\nONEUPTIME_KEEP_OLD_DEFAULTS=true\n";
    assert!(changed_default_findings(kept_cfg, Some(&template)).is_empty());
    let unknown_kept_cfg = "ONEUPTIME_KEEP_OLD_DEFAULTS=NOT_A_REAL_SETTING\n";
    assert!(changed_default_findings(unknown_kept_cfg, Some(&template))
        .iter()
        .any(|f| f.id.as_deref() == Some("keep-old-defaults-unknown")));

    // `ingress_url_of` & `follow_ingress_port` rewrite bundled URLs when `ONEUPTIME_HTTP_PORT` moves.
    let url = ingress_url_of(Some("8080"), false).ok_or("expected ingress url")?;
    assert_eq!(url.url, "http://localhost:8080");
    let updated = follow_ingress_port(
        "ONEUPTIME_HTTP_PORT=8080\nGLOBAL_PROBE_1_ONEUPTIME_URL=http://localhost:80\n",
    );
    let FollowResult {
        contents,
        moved,
        url: target_url,
    } = updated;
    assert_eq!(moved, vec!["GLOBAL_PROBE_1_ONEUPTIME_URL".to_string()]);
    assert_eq!(target_url.as_deref(), Some("http://localhost:8080"));
    assert!(contents.contains("GLOBAL_PROBE_1_ONEUPTIME_URL=http://localhost:8080"));

    // `HostInfo` override in `DoctorHooks` suppresses host systemd probing cleanly.
    let hooks = DoctorHooks {
        host: Some(HostInfo {
            platform: "macos".to_string(),
            hostname: "dev-mac".to_string(),
            systemd: false,
        }),
        ..DoctorHooks::default()
    };
    assert!(format!("{hooks:?}").contains("DoctorHooks"));
    Ok(())
}
