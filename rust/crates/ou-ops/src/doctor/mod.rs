//! `oneuptime doctor`: `npm run doctor` (Scripts/Install/Doctor.js) on a
//! Docker Compose install. It reads config.env, checks Docker and whether it
//! starts at boot, every service's container (stopped, restarting, killed for
//! memory, unhealthy, starting, recent restarts, memory near limit, release
//! mismatch, scale tiers, `ENCRYPTION_SECRET` mismatch, bundled probe URLs),
//! root and datastore volume disks, backup/doctor schedules, offsite backups,
//! the ingress, OTLP over gRPC, OneUptime's own health checks (or in-container
//! fallback when the ingress is not ready), `HOST` reachability, proxy headers,
//! server-side address check, TLS certificate and CoreSSL logs, host-check
//! reporting (`--report`/`--every`), log/reference search (`--logs`, `--since`,
//! `--reference`), interactive/scripted fixes (`--fix`/`--yes`), and redacted
//! support bundle archives (`--bundle`).

pub mod address;
pub mod config_checks;
pub mod container_runs;
pub mod finding;
pub mod in_container_fallback;
pub mod kubernetes;
pub mod logs_and_bundle;
pub mod quickstart;
pub mod schedules;
pub mod server;
pub mod services;

use std::collections::HashMap;
use std::fs;
use std::future::Future;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::Duration;

use chrono::{DateTime, Utc};
use ou_http_kit::cluster_key::{encode_cluster_key_header_value, CLUSTER_KEY_HEADER};
use serde_json::Value;

use self::address::{
    address_check_findings, address_findings, ask_address_check, certificate_findings,
    core_ssl_log_lines_of, inspect_certificate, is_loopback_or_empty, otlp_grpc_findings,
    otlp_grpc_target_of, proxy_findings, CertificateOutcome,
};
use self::config_checks::{
    apply_safe_config_fixes, compose_env_file_findings, config_findings_without_log_level,
    host_findings, is_ip_address, log_level_findings_for, not_read_findings, split_host, DOCS_URL,
};
use self::container_runs::{
    changed_settings_of, container_run_findings, encryption_secret_mismatch_findings, fixes_of,
    make_fixes, probe_url_findings, FixContext,
};
use self::finding::{
    quiet_lines_of, report_finding_of, summary_of, Finding, Level, Report, Target,
};
use self::in_container_fallback::{
    ask_the_app, datastore_findings, disk_entry_of, volume_disk_findings, volume_disks_of,
    APP_SERVICE,
};
use self::kubernetes::AppAnswer;
use self::logs_and_bundle::{
    logs_section_of, reference_of, since_of, write_support_bundle, BundleInputs,
    DEFAULT_REFERENCE_SINCE, DEFAULT_SINCE,
};
use self::schedules::{
    awaits_host_reports, every_minutes_of, host_checks_body_of, schedule_backups, schedule_doctor,
    send_host_checks, stopped_body_of, DoctorScheduleMode, HostChecksOutcome, ScheduleEffects,
    SystemScheduleEffects,
};
use self::server::{
    products_findings, server_findings, server_findings_with_words, skipped_of,
    without_findings_said, ServerWords,
};
use self::services::{services_snapshot, COMMAND_TIMEOUT};
use crate::compose::{compose, words};
use crate::console::{Console, NOTE, OK, STOP, WARN};
use crate::files::{
    make_private, not_written_fix_of, not_written_reason_of, rewrite_config, shared_finding_of,
    unreadable_finding_of,
};
use crate::http::{ask, ask_accepting_any_cert, Asked, Request, REQUEST_TIMEOUT};
use crate::in_container_diagnose::{ask_otlp_grpc, OtlpGrpcAnswer};
use crate::ingress::{ingress_of, reads_proxy_protocol, PROXY_PROTOCOL_SETTING};
use crate::init::gigabytes;
use crate::offsite::{redact_secrets, test_destination};
use crate::preflight_checks::{
    docker_boot_findings, known_setting_names, own_certificate_findings,
    scale_tier_running_findings, setting_name_findings, trusted_ca_file_findings,
    trusted_ca_file_of, DaemonInfo, HostInfo, DATA_DISK_URL, LOW_FREE_SHARE,
};
use crate::runner::{Command, Finished, Runner};
use crate::settings::{is_placeholder_value, Environment, Settings};
use crate::update_parity::{changed_default_findings, read_template_settings};
use crate::CONFIG_FILE;

/// Where OneUptime says how it is.
pub const DOCTOR_PATH: &str = "/api/admin/health/doctor";
/// Where the ingress says whether OneUptime is ready.
pub const READY_PATH: &str = "/status/ready";
/// Below this, the databases soon stop (Doctor.js MINIMUM_FREE_DISK_TO_RUN_BYTES).
pub const MINIMUM_FREE_DISK_TO_RUN_BYTES: u64 = 2_000_000_000;
const MINIMUM_FREE_DISK_BYTES: u64 = 20_000_000_000;
const IMAGES_SIZE_GB: u64 = 15;
const NOT_READY_REASON_LENGTH: usize = 300;
const MINIMUM_DOCKER_VERSION: (u64, u64) = (20, 10);
const DOCKER_INSTALL_URL: &str = "https://docs.docker.com/engine/install/";
const COMPOSE_INSTALL_URL: &str = "https://docs.docker.com/compose/install/linux/";
const FREE_DISK_FIX: &str = "Free up space: npm run cleanup removes the images of earlier OneUptime releases that no container uses, and nothing of another project on this server. Never remove a volume: OneUptime keeps its data in its volumes.";

/// `oneuptime doctor`'s options, as `npm run doctor`'s.
#[derive(Debug, Clone, Default, clap::Args)]
pub struct DoctorArgs {
    /// The OneUptime folder, where config.env is: this folder by default.
    #[arg(long, default_value = ".")]
    pub folder: PathBuf,
    /// Print the report as JSON (DoctorReport.schema.json), and nothing else.
    #[arg(long)]
    pub json: bool,
    /// Print only what needs attention.
    #[arg(long)]
    pub quiet: bool,
    /// Print what is fine too.
    #[arg(long)]
    pub all: bool,
    /// Make the safe fixes to config.env and offer Docker follow-up fixes.
    #[arg(long)]
    pub fix: bool,
    /// Say yes to every follow-up fix `--fix` offers, without asking.
    #[arg(long)]
    pub yes: bool,
    /// As npm start runs it, after starting OneUptime: never exits 1.
    #[arg(long = "after-start")]
    pub after_start: bool,
    /// As npm start runs it after a step fails (`DoctorOnFailure.sh`).
    #[arg(long = "after-failure")]
    pub after_failure: bool,
    /// Write a redacted `oneuptime-support-<host>-<UTC>.tar.gz` archive.
    #[arg(long)]
    pub bundle: bool,
    /// Show recent errors from every service's log.
    #[arg(long)]
    pub logs: bool,
    /// How far back `--logs` / `--reference` reads (e.g. `30m`, `6h`, `2d`, `2026-12-04`).
    #[arg(long)]
    pub since: Option<String>,
    /// Find log lines naming this error reference, with surrounding context.
    #[arg(long)]
    pub reference: Option<String>,
    /// Post this server's host-side findings to OneUptime Health.
    #[arg(long)]
    pub report: bool,
    /// Interval of a scheduled `--report` run (`5m`, `10m`, `15m`, `30m`, `1h`).
    #[arg(long)]
    pub every: Option<String>,
    /// Check a standalone compose.quickstart.yml install from inside the app container.
    #[arg(long)]
    pub quickstart: bool,
    /// Exit 0 whatever the doctor finds (used with --quickstart).
    #[arg(long = "exit-zero")]
    pub exit_zero: bool,
}

/// What the doctor runs with: the commands it may run, the time, who it runs as.
pub struct DoctorContext<'a> {
    /// Runs docker and df.
    pub runner: &'a dyn Runner,
    /// Now.
    pub now: DateTime<Utc>,
    /// The id this process runs as.
    pub uid: Option<u32>,
    /// Makes a secret for --fix.
    pub make_secret: &'a mut dyn FnMut() -> String,
}

impl std::fmt::Debug for DoctorContext<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DoctorContext")
            .field("now", &self.now)
            .field("uid", &self.uid)
            .finish_non_exhaustive()
    }
}

/// Async certificate inspection hook.
pub type CertCheckHook<'a> = &'a dyn Fn(
    String,
    u16,
    Option<String>,
)
    -> Pin<Box<dyn Future<Output = CertificateOutcome> + Send>>;

/// Async OTLP over gRPC hook.
pub type OtlpGrpcHook<'a> =
    &'a dyn Fn(String, u16, bool) -> Pin<Box<dyn Future<Output = OtlpGrpcAnswer> + Send>>;

/// Async HTTP request hook (used for public address proof, address check, host checks).
pub type PublicProofHook<'a> = &'a dyn Fn(String) -> Pin<Box<dyn Future<Output = Asked> + Send>>;

/// Async host-checks POST hook.
pub type HostChecksHook<'a> =
    &'a dyn Fn(Value) -> Pin<Box<dyn Future<Output = HostChecksOutcome> + Send>>;

/// Optional overrides for external network/host/schedule effects so tests remain
/// deterministic without touching host systemd/cron or the public internet.
#[derive(Default)]
pub struct DoctorHooks<'a> {
    /// Override host platform/hostname/systemd info for `docker_boot_findings`.
    pub host: Option<HostInfo>,
    /// Override schedule filesystem & crontab effects for backup/doctor schedules.
    pub schedule_effects: Option<&'a dyn ScheduleEffects>,
    /// Override TLS certificate probe for `HOST:443`.
    pub check_certificate: Option<CertCheckHook<'a>>,
    /// Override OTLP over gRPC h2c probe.
    pub ask_otlp_grpc: Option<OtlpGrpcHook<'a>>,
    /// Override `GET <publicUrl>/status-page-api/custom-domain-readiness/<proof>`.
    pub ask_public_proof: Option<PublicProofHook<'a>>,
    /// Override `POST <ingress>/api/admin/health/host-checks`.
    pub send_host_checks: Option<HostChecksHook<'a>>,
    /// Whether interactive prompts on stdin may be asked during `--fix` without `--yes`.
    pub interactive: bool,
    /// Hostname override for support bundle archive naming.
    pub hostname: Option<String>,
}

impl std::fmt::Debug for DoctorHooks<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DoctorHooks")
            .field("host", &self.host)
            .field("has_schedule_effects", &self.schedule_effects.is_some())
            .field("has_check_certificate", &self.check_certificate.is_some())
            .field("has_ask_otlp_grpc", &self.ask_otlp_grpc.is_some())
            .field("has_ask_public_proof", &self.ask_public_proof.is_some())
            .field("has_send_host_checks", &self.send_host_checks.is_some())
            .field("interactive", &self.interactive)
            .field("hostname", &self.hostname)
            .finish()
    }
}

impl DoctorHooks<'_> {
    /// Production hooks using real system host info, network, TLS, and schedules.
    pub fn system() -> Self {
        Self {
            interactive: std::io::IsTerminal::is_terminal(&std::io::stdin()),
            ..Self::default()
        }
    }
}

/// How a run ended: its findings, the server's answer, HOST.
struct Ended {
    findings: Vec<Finding>,
    answer: Option<Value>,
    host: Option<String>,
    bundle_failed: bool,
}

/// Runs the doctor with default system hooks; returns the exit code.
pub async fn run(
    args: &DoctorArgs,
    console: &mut Console<'_>,
    context: &mut DoctorContext<'_>,
) -> i32 {
    run_with_hooks(args, console, context, &DoctorHooks::default()).await
}

/// Runs the doctor with custom hooks (for deterministic testing); returns the exit code.
pub async fn run_with_hooks(
    args: &DoctorArgs,
    console: &mut Console<'_>,
    context: &mut DoctorContext<'_>,
    hooks: &DoctorHooks<'_>,
) -> i32 {
    if args.quickstart {
        let mut argv = Vec::new();
        if args.json {
            argv.push("--json".to_string());
        }
        if args.quiet {
            argv.push("--quiet".to_string());
        }
        if args.exit_zero {
            argv.push("--exit-zero".to_string());
        }
        if args.all {
            argv.push("--all".to_string());
        }
        if args.fix {
            argv.push("--fix".to_string());
        }
        if args.after_start {
            argv.push("--after-start".to_string());
        }
        let env = |key: &str| std::env::var(key).ok();
        let qs_context = quickstart::QuickstartContext {
            env: &env,
            now: context.now,
            hostname: quickstart::system_hostname(),
            check_timeout: quickstart::CHECK_TIMEOUT,
            server_timeout: quickstart::SERVER_TIMEOUT,
        };
        return Box::pin(quickstart::run(&argv, console, &qs_context)).await;
    }
    let as_json = args.json;
    let quiet = !as_json && args.quiet;
    let mut said: Vec<String> = Vec::new();
    let outcome = check(args, &mut said, console, context, hooks).await;
    let (code, ended) = match outcome {
        Ok(Checked::Stopped(code, entry)) => {
            said.push(entry.text());
            (
                code,
                Ended {
                    findings: vec![entry],
                    answer: None,
                    host: None,
                    bundle_failed: false,
                },
            )
        }
        Ok(Checked::Done(ended)) => {
            let code = if ended.bundle_failed {
                2
            } else {
                exit_code_for(args, &ended)
            };
            (code, ended)
        }
        Err(reason) => {
            let code = if args.after_start { 0 } else { 2 };
            let message = format!("The doctor could not finish ({reason}).");
            if !as_json {
                console.warn(&message);
            }
            let failed = Ended {
                findings: vec![Finding::new("doctor-failed", Level::Fix, message, None)],
                answer: None,
                host: None,
                bundle_failed: false,
            };
            if as_json {
                console.say(&report_of(args, context.now, &failed, code).to_json());
            }
            return code;
        }
    };
    if as_json {
        console.say(&report_of(args, context.now, &ended, code).to_json());
    } else if quiet {
        let lines = quiet_lines_of(&ended.findings, &summary_of(&ended.findings));
        if !lines.is_empty() {
            console.say(&lines.join("\n"));
        }
    } else {
        for line in said {
            console.say(&line);
        }
    }
    code
}

enum Checked {
    /// Stopped at the start, on this finding.
    Stopped(i32, Finding),
    /// Every check ran.
    Done(Ended),
}

fn exit_code_for(args: &DoctorArgs, ended: &Ended) -> i32 {
    let has_fix = ended.findings.iter().any(|entry| entry.level == Level::Fix);
    i32::from(!args.after_start && has_fix)
}

/// Doctor.js's `composeReportOf`.
fn report_of(args: &DoctorArgs, now: DateTime<Utc>, ended: &Ended, code: i32) -> Report {
    let version = ended
        .answer
        .as_ref()
        .and_then(|answer| answer.get("version"))
        .and_then(|version| version.get("current"))
        .and_then(Value::as_str)
        .filter(|current| !current.is_empty())
        .map(str::to_string);
    Report {
        schema_version: 1,
        tool: "npm-run-doctor",
        tool_version: Some(env!("CARGO_PKG_VERSION").to_string()),
        version,
        checked_at: now.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
        target: Target {
            kind: "docker-compose",
            context: None,
            namespace: None,
            release: None,
            folder: Some(folder_of(&args.folder)),
            host: ended.host.clone(),
        },
        findings: ended
            .findings
            .iter()
            .filter(|entry| entry.unchecked_count == 0)
            .map(report_finding_of)
            .collect(),
        skipped: skipped_of(ended.answer.as_ref()),
        summary: summary_of(&ended.findings),
        exit_code: code,
    }
}

/// The folder as the report names it: absolute.
pub fn folder_of(folder: &Path) -> String {
    fs::canonicalize(folder)
        .unwrap_or_else(|_| folder.to_path_buf())
        .display()
        .to_string()
}

fn stopped(code: i32, entry: Finding) -> Result<Checked, String> {
    Ok(Checked::Stopped(code, entry))
}

struct ValidatedDoctorOptions {
    reference: Option<String>,
    since: String,
    show_logs: bool,
    every_minutes: Option<u32>,
}

fn validate_doctor_options(args: &DoctorArgs) -> Result<ValidatedDoctorOptions, Box<Checked>> {
    let reference = match &args.reference {
        None => None,
        Some(given) => match reference_of(given) {
            Some(valid) => Some(valid),
            None => {
                return Err(Box::new(Checked::Stopped(
                    2,
                    Finding::fix(
                        "doctor-option-invalid",
                        if given.trim().is_empty() {
                            "--reference needs the reference to look for.".to_string()
                        } else {
                            format!("--reference {given} is not a reference.")
                        },
                        "Give the reference the error message shows, such as --reference 1a2b3c4d.",
                    ),
                )));
            }
        },
    };
    let since = match &args.since {
        None => {
            if reference.is_some() {
                DEFAULT_REFERENCE_SINCE.to_string()
            } else {
                DEFAULT_SINCE.to_string()
            }
        }
        Some(given) => match since_of(given) {
            Some(valid) => valid,
            None => {
                return Err(Box::new(Checked::Stopped(
                    2,
                    Finding::fix(
                        "doctor-option-invalid",
                        if given.trim().is_empty() {
                            "--since needs how far back to read the logs.".to_string()
                        } else {
                            format!("--since {given} is not a time to read the logs from.")
                        },
                        "Give how far back to read, such as --since 30m, --since 6h or --since 2d, or a date, such as --since 2026-12-04.",
                    ),
                )));
            }
        },
    };
    let show_logs = args.logs || args.since.is_some() || args.reference.is_some();

    let every_minutes = match &args.every {
        None => None,
        Some(given) => {
            if !args.report {
                return Err(Box::new(Checked::Stopped(
                    2,
                    Finding::fix(
                        "doctor-option-invalid",
                        "--every says how often a schedule runs --report, so it goes with --report.",
                        "Give 5m, 10m, 15m, 30m or 1h, such as --report --every 15m, or leave --every out for a run by hand.",
                    ),
                )));
            }
            match every_minutes_of(given) {
                Some(mins) => Some(mins),
                None => {
                    return Err(Box::new(Checked::Stopped(
                        2,
                        Finding::fix(
                            "doctor-option-invalid",
                            if given.trim().is_empty() {
                                "--every needs how often the doctor runs.".to_string()
                            } else {
                                format!("--every {given} is not how often the doctor may run.")
                            },
                            "Give 5m, 10m, 15m, 30m or 1h, such as --report --every 15m, or leave --every out for a run by hand.",
                        ),
                    )));
                }
            }
        }
    };

    if args.fix && (args.json || args.quiet) {
        return Err(Box::new(Checked::Stopped(
            2,
            Finding::fix(
                "doctor-option-invalid",
                format!(
                    "--fix asks before each fix it makes, and says what it changed, so it does not run with {}.",
                    if args.json { "--json" } else { "--quiet" }
                ),
                "Run npm run doctor -- --fix on its own, then check again.",
            ),
        )));
    }
    if args.bundle && (args.json || args.quiet) {
        return Err(Box::new(Checked::Stopped(
            2,
            Finding::fix(
                "doctor-option-invalid",
                format!(
                    "--bundle puts the report it prints in the archive it writes, so it does not run with {}.",
                    if args.json { "--json" } else { "--quiet" }
                ),
                "Run npm run doctor -- --bundle on its own, and attach the archive it writes.",
            ),
        )));
    }

    Ok(ValidatedDoctorOptions {
        reference,
        since,
        show_logs,
        every_minutes,
    })
}

#[derive(Default)]
struct DockerCheckState {
    docker_works: bool,
    compose_services: Option<Vec<String>>,
    service_names: Vec<String>,
    running_services: Vec<String>,
    healthy_services: Vec<String>,
    containers_seen: Vec<Value>,
    waiting_seen: Vec<(String, Vec<String>)>,
    disk_is_low: bool,
}

fn collect_docker_and_disk_findings(
    args: &DoctorArgs,
    settings: &Settings,
    env: &Environment,
    raw: &str,
    context: &DoctorContext<'_>,
    hooks: &DoctorHooks<'_>,
    findings: &mut Vec<Finding>,
) -> DockerCheckState {
    let mut state = DockerCheckState::default();
    if args.after_start {
        return state;
    }

    let (docker, daemon) = docker_findings_with_daemon(context.runner, &args.folder);
    state.docker_works = daemon.is_some() && !docker.iter().any(|entry| entry.level == Level::Fix);
    findings.extend(docker);
    if let Some((ref daemon_info, _)) = daemon.as_ref().filter(|_| state.docker_works) {
        let host_info = hooks.host.clone().unwrap_or_else(HostInfo::current);
        findings.extend(docker_boot_findings(
            context.runner,
            daemon_info,
            &host_info,
            true,
        ));
    }
    if state.docker_works {
        let mut snapshot = services_snapshot(context.runner, &args.folder, env);
        state.compose_services = snapshot.compose_services.clone();
        findings.extend(snapshot.findings);

        if !snapshot.service_names.is_empty() {
            state.service_names = snapshot.service_names.clone();
            state.running_services = snapshot.running_services.clone();
            state.healthy_services = snapshot.healthy_services.clone();
            state.containers_seen = snapshot.containers.clone();
            state.waiting_seen = snapshot.waiting.clone();

            let waiting_names: Vec<&str> = state
                .waiting_seen
                .iter()
                .flat_map(|(_, others)| others.iter().map(String::as_str))
                .collect();
            let checked_services: Vec<String> = state
                .service_names
                .iter()
                .filter(|s| !waiting_names.contains(&s.as_str()))
                .cloned()
                .collect();

            findings.extend(container_run_findings(
                context.runner,
                &args.folder,
                env,
                &checked_services,
                &state.containers_seen,
                context.now,
            ));

            findings.extend(scale_tier_running_findings(
                env,
                &snapshot.services_output,
                &state.containers_seen,
                Some(context.runner),
                &args.folder,
            ));

            let mut logs_once = |service: &str| -> Vec<String> {
                if let Some(cached) = snapshot.logs_read.get(service) {
                    return cached.clone();
                }
                let read = context.runner.run(
                    &compose(
                        &args.folder,
                        env,
                        &words(&["logs", "--no-color", "--tail", "200", service]),
                    )
                    .timeout(COMMAND_TIMEOUT),
                );
                let lines = if read.succeeded() {
                    services::log_details_of(&services::log_lines_of(&read.stdout, 200))
                } else {
                    Vec::new()
                };
                snapshot
                    .logs_read
                    .insert(service.to_string(), lines.clone());
                lines
            };
            findings.extend(encryption_secret_mismatch_findings(
                &checked_services,
                &state.containers_seen,
                &mut logs_once,
                &settings.trimmed("ENCRYPTION_SECRET_FILE"),
            ));

            findings.extend(probe_url_findings(raw, &state.containers_seen));
        }
    }
    if let Some((_, ref root_dir)) = daemon.as_ref().filter(|_| state.docker_works) {
        let root = root_dir.as_str();
        let root_df = if root.is_empty() {
            None
        } else {
            let res = context
                .runner
                .run(&Command::new("df", ["-Pk", root]).timeout(COMMAND_TIMEOUT));
            res.succeeded()
                .then(|| disk_entry_of(&res.stdout))
                .flatten()
        };
        let root_disk_findings = match &root_df {
            Some(disk) => root_disk_findings_of(disk.free_bytes, disk.total_bytes, root),
            None => Vec::new(),
        };
        let volume_disks =
            volume_disks_of(context.runner, &args.folder, env, &state.running_services);
        let vol_findings = volume_disk_findings(
            root_df.as_ref(),
            root,
            &volume_disks,
            MINIMUM_FREE_DISK_TO_RUN_BYTES,
        );
        state.disk_is_low = root_disk_findings
            .iter()
            .chain(vol_findings.iter())
            .any(|f| f.level == Level::Fix);
        findings.extend(root_disk_findings);
        findings.extend(vol_findings);
    }
    state
}

struct ServerCheckState {
    host_is_an_address: bool,
    public_url: Option<String>,
    answer_json: Option<Value>,
    address_proof: Option<String>,
    are_scheduled_backups_on: Option<bool>,
}

async fn collect_ingress_and_server_findings(
    args: &DoctorArgs,
    settings: &Settings,
    env: &Environment,
    docker: &DockerCheckState,
    context: &DoctorContext<'_>,
    hooks: &DoctorHooks<'_>,
    findings: &mut Vec<Finding>,
) -> ServerCheckState {
    let proxy_protocol = reads_proxy_protocol(settings.get(PROXY_PROTOCOL_SETTING));
    let ingress = ingress_of(settings);
    let ready = ask(&request(
        reqwest::Method::GET,
        format!("{}{READY_PATH}", ingress.url),
        &ingress.host,
        Vec::new(),
    ))
    .await;
    let is_ready = matches!(&ready, Ok(answer) if answer.status == 200);
    findings.push(ingress_finding(&ingress.url, &ready));

    if is_ready {
        if let Some(target) = otlp_grpc_target_of(settings) {
            let otlp_answer = match hooks.ask_otlp_grpc {
                Some(hook) => hook(target.address.clone(), target.port, proxy_protocol).await,
                None => ask_otlp_grpc(&target.address, target.port, proxy_protocol).await,
            };
            findings.extend(otlp_grpc_findings(settings, &otlp_answer));
        }
    }

    let host_is_an_address = !host_findings(settings)
        .iter()
        .any(|entry| entry.level == Level::Fix);
    let public_url = host_is_an_address
        .then(|| public_url_of(settings))
        .flatten();
    let secret = settings.trimmed("ONEUPTIME_SECRET");
    let mut answer_json: Option<Value> = None;
    let mut address_proof: Option<String> = None;
    let mut are_scheduled_backups_on: Option<bool> = None;

    if is_ready && !secret.is_empty() && !is_placeholder_value(&secret) {
        let key = encode_cluster_key_header_value(&secret).unwrap_or_default();
        let asked = ask(&request(
            reqwest::Method::POST,
            format!("{}{DOCTOR_PATH}", ingress.url),
            &ingress.host,
            vec![(CLUSTER_KEY_HEADER.to_string(), key)],
        ))
        .await;
        let asked = without_findings_said(Some(asked), findings);
        findings.extend(server_findings(
            asked.as_ref(),
            public_url.as_deref(),
            &settings.trimmed("ONEUPTIME_SECRET_FILE"),
        ));
        if let Some(Ok(answer)) = &asked {
            if answer.status == 200 {
                if let Some(json) = &answer.json {
                    address_proof = json
                        .get("addressProof")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    are_scheduled_backups_on =
                        json.get("areScheduledBackupsOn").and_then(Value::as_bool);
                    findings.extend(products_findings(
                        json.get("products"),
                        public_url.as_deref(),
                    ));
                    answer_json = Some(json.clone());
                }
            }
        }
    } else if docker.docker_works && !is_ready {
        let inside = if docker.running_services.iter().any(|s| s == APP_SERVICE) {
            ask_the_app(context.runner, &args.folder, env)
        } else {
            None
        };
        let compose_words = ServerWords::compose(&settings.trimmed("ONEUPTIME_SECRET_FILE"));
        match inside {
            Some(AppAnswer::Answered { answer, .. })
                if answer.status == 200 && answer.json.is_some() =>
            {
                let asked_ok: Asked = Ok(answer.clone());
                findings.extend(server_findings_with_words(
                    Some(&asked_ok),
                    public_url.as_deref(),
                    &compose_words,
                ));
                if let Some(json) = answer.json {
                    findings.extend(products_findings(
                        json.get("products"),
                        public_url.as_deref(),
                    ));
                    answer_json = Some(json);
                }
            }
            other => {
                if let Some(AppAnswer::Skipped {
                    key_file,
                    key_file_error,
                }) = &other
                {
                    let (msg, fix) = match (key_file, key_file_error) {
                        (Some(file), Some(err)) => (
                            format!(
                                "OneUptime's app container could not read {file} (ONEUPTIME_SECRET_FILE: {err}), so the doctor cannot ask it how it is."
                            ),
                            compose_words.key_file_fix.clone(),
                        ),
                        (Some(file), None) => (
                            format!(
                                "The key in {file} (ONEUPTIME_SECRET_FILE) is empty or still a value OneUptime ships, which it refuses from every caller, so the doctor cannot ask it how it is."
                            ),
                            compose_words.key_file_fix.clone(),
                        ),
                        (None, _) => (
                            compose_words.key_placeholder.clone(),
                            compose_words.key_placeholder_fix.clone(),
                        ),
                    };
                    findings.push(Finding::warn("server-key-placeholder", msg, fix));
                } else if let Some(AppAnswer::Answered { answer, .. }) = &other {
                    if answer.status == 404 {
                        let asked_404: Asked = Ok(answer.clone());
                        findings.extend(server_findings_with_words(
                            Some(&asked_404),
                            public_url.as_deref(),
                            &compose_words,
                        ));
                    }
                }
                findings.extend(datastore_findings(
                    context.runner,
                    &args.folder,
                    env,
                    settings,
                    &docker.service_names,
                    &docker.healthy_services,
                ));
            }
        }
    }

    ServerCheckState {
        host_is_an_address,
        public_url,
        answer_json,
        address_proof,
        are_scheduled_backups_on,
    }
}

struct DoctorCheckEnv<'a, 'ctx, 'hooks> {
    args: &'a DoctorArgs,
    settings: &'a Settings,
    env: &'a Environment,
    context: &'a DoctorContext<'ctx>,
    hooks: &'a DoctorHooks<'hooks>,
}

async fn collect_public_reachability_and_tls_findings(
    run: &DoctorCheckEnv<'_, '_, '_>,
    docker: &DockerCheckState,
    server: &ServerCheckState,
    findings: &mut Vec<Finding>,
) {
    let args = run.args;
    let settings = run.settings;
    let env = run.env;
    let context = run.context;
    let hooks = run.hooks;
    let raw_host = settings.trimmed("HOST");
    if let (Some(proof), Some(ref pub_url)) = (server.address_proof.as_deref(), &server.public_url)
    {
        if !is_loopback_or_empty(&raw_host) {
            let proof_url = format!("{pub_url}/status-page-api/custom-domain-readiness/{proof}");
            let reached = match hooks.ask_public_proof {
                Some(hook) => hook(proof_url).await,
                None => {
                    let req = request(reqwest::Method::GET, proof_url, &raw_host, Vec::new());
                    ask_accepting_any_cert(&req).await
                }
            };
            findings.extend(address_findings(pub_url, &reached));

            let has_request_info = matches!(
                &reached,
                Ok(ans) if ans.status == 200 && ans.json.as_ref().and_then(|j| j.get("request")).is_some_and(Value::is_object)
            );
            let checked = if !args.after_start && has_request_info {
                let resp = ask_address_check(settings).await;
                address_check_findings(resp.as_ref(), pub_url)
            } else {
                Vec::new()
            };
            let checked_ids: Vec<&str> = checked.iter().filter_map(|e| e.id.as_deref()).collect();
            for entry in proxy_findings(pub_url, &raw_host, &reached) {
                if !entry
                    .id
                    .as_deref()
                    .is_some_and(|id| checked_ids.contains(&id))
                {
                    findings.push(entry);
                }
            }
            findings.extend(checked);
        }
    }

    let (hostname, _) = split_host(&raw_host);
    if settings.trimmed("PROVISION_SSL") == "true"
        && server.host_is_an_address
        && !hostname.is_empty()
        && !is_loopback_or_empty(&raw_host)
        && !is_ip_address(&hostname)
    {
        let trusted_ca =
            trusted_ca_file_of(settings, &args.folder).and_then(|p| fs::read_to_string(p).ok());
        let presented = match hooks.check_certificate {
            Some(hook) => hook(hostname.clone(), 443, trusted_ca).await,
            None => inspect_certificate(&hostname, 443, trusted_ca.as_deref()).await,
        };
        let needs_ssl_log = match &presented {
            CertificateOutcome::Failed(_) => true,
            CertificateOutcome::Presented(info) => !info.authorized,
        };
        let ssl_log = if docker.docker_works && needs_ssl_log {
            let res = context.runner.run(
                &compose(
                    &args.folder,
                    env,
                    &words(&["logs", "--no-color", "--tail", "2000", APP_SERVICE]),
                )
                .timeout(COMMAND_TIMEOUT),
            );
            if res.succeeded() {
                core_ssl_log_lines_of(&res.stdout, 2000)
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        findings.extend(certificate_findings(
            &hostname,
            &presented,
            context.now,
            &ssl_log,
            &settings.trimmed("ACME_DIRECTORY_URL"),
            &settings.trimmed("ACME_DNS_PROVIDER"),
        ));
    }
}

struct ReportAndRenderInputs<'a> {
    args: &'a DoctorArgs,
    options: &'a ValidatedDoctorOptions,
    settings: &'a Settings,
    env: &'a Environment,
    raw: &'a str,
    config_path: &'a Path,
    config_changes: &'a [(String, String)],
    docker: &'a DockerCheckState,
    answer_json: Option<&'a Value>,
    host: Option<&'a str>,
    doctor_sched_mode: Option<DoctorScheduleMode>,
}

async fn report_and_render_doctor_outcome(
    inputs: &ReportAndRenderInputs<'_>,
    console: &mut Console<'_>,
    context: &DoctorContext<'_>,
    hooks: &DoctorHooks<'_>,
    said: &mut Vec<String>,
    findings: &mut Vec<Finding>,
) -> bool {
    let args = inputs.args;
    let host_checks_body = if args.report {
        let filtered: Vec<Finding> = findings
            .iter()
            .filter(|e| e.covers.is_empty())
            .cloned()
            .collect();
        let exit_code = i32::from(filtered.iter().any(|e| e.level == Level::Fix));
        let temp_ended = Ended {
            findings: filtered,
            answer: inputs.answer_json.cloned(),
            host: inputs.host.map(str::to_string),
            bundle_failed: false,
        };
        let report = report_of(args, context.now, &temp_ended, exit_code);
        Some(host_checks_body_of(&report, inputs.options.every_minutes))
    } else if inputs.doctor_sched_mode == Some(DoctorScheduleMode::Off)
        && (args.after_start || args.fix)
        && awaits_host_reports(inputs.answer_json)
    {
        Some(stopped_body_of())
    } else {
        None
    };

    if let Some(body) = host_checks_body {
        let told = match hooks.send_host_checks {
            Some(hook) => hook(body).await,
            None => send_host_checks(inputs.settings, body).await,
        };
        if !told.told {
            findings.push(Finding::new(
                "host-checks-not-reported",
                Level::Warn,
                told.message.unwrap_or_else(|| {
                    "OneUptime Health was not told what this run found.".to_string()
                }),
                told.fix,
            ));
        } else if args.report {
            findings.push(Finding::note(
                "host-checks-reported",
                "OneUptime Health was told what this run found, and lists it under Seen from the host.",
            ));
        } else {
            said.push(format!(
                "  {OK} Checks: OneUptime Health no longer awaits the reports of npm run doctor -- --report: DOCTOR_SCHEDULE=off in {CONFIG_FILE}."
            ));
        }
    }

    let mut bundle_failed = false;
    if !args.json && !args.quiet {
        let extra_logs = if inputs.options.show_logs && inputs.docker.docker_works {
            logs_section_of(
                context.runner,
                &args.folder,
                inputs.env,
                &inputs.options.since,
                inputs.options.reference.as_deref(),
            )
        } else {
            Vec::new()
        };
        render_human(args, findings, &extra_logs, said);

        if !args.after_start && args.fix && inputs.docker.docker_works {
            let fix_ctx = FixContext {
                folder: &args.folder,
                config_path: inputs.config_path,
                env: inputs.env,
                runner: context.runner,
                raw_config: inputs.raw,
                now: context.now,
                service_names: &inputs.docker.service_names,
                containers: &inputs.docker.containers_seen,
                waiting: &inputs.docker.waiting_seen,
                config_changes: inputs.config_changes,
                disk_is_low: inputs.docker.disk_is_low,
            };
            let fixes = fixes_of(&fix_ctx);
            make_fixes(
                &fixes,
                args.yes,
                hooks.interactive,
                context.runner,
                &args.folder,
                inputs.env,
                console,
                said,
            );
        }

        if args.bundle {
            let bundle_inputs = BundleInputs {
                folder: &args.folder,
                settings: inputs.settings,
                raw_config: inputs.raw,
                runner: context.runner,
                env: inputs.env,
                docker_works: inputs.docker.docker_works,
                service_names: &inputs.docker.service_names,
                running_services: &inputs.docker.running_services,
                server_answer: inputs.answer_json,
                said,
                now: context.now,
                hostname: hooks.hostname.as_deref(),
            };
            let mut bundle_lines = Vec::new();
            if write_support_bundle(&bundle_inputs, &mut bundle_lines)
                .await
                .is_none()
            {
                bundle_failed = true;
            }
            said.extend(bundle_lines);
        }
    }

    bundle_failed
}

async fn check(
    args: &DoctorArgs,
    said: &mut Vec<String>,
    console: &mut Console<'_>,
    context: &mut DoctorContext<'_>,
    hooks: &DoctorHooks<'_>,
) -> Result<Checked, String> {
    // 1. Validate option combinations and values.
    let options = match validate_doctor_options(args) {
        Ok(options) => options,
        Err(stopped_checked) => return Ok(*stopped_checked),
    };

    if args.after_failure {
        said.push("npm start did not finish. Running npm run doctor to see why:".to_string());
    }

    let start_code = if args.after_start { 0 } else { 1 };
    let config_path = args.folder.join(CONFIG_FILE);
    if !config_path.exists() {
        return stopped(
            start_code,
            Finding::fix(
                "config-missing",
                format!("{CONFIG_FILE} is missing, so this folder holds no OneUptime to check."),
                "Run npm run doctor in the oneuptime folder that npm start ran in.",
            ),
        );
    }
    if let Some(unreadable) = unreadable_finding_of(&config_path, "npm run doctor", context.uid) {
        return stopped(
            start_code,
            Finding::fix("config-unreadable", unreadable.message, unreadable.fix),
        );
    }
    let mut raw = fs::read_to_string(&config_path).map_err(|error| error.to_string())?;
    let mut findings: Vec<Finding> = Vec::new();
    let mut config_changes: Vec<(String, String)> = Vec::new();
    if args.fix {
        let before = raw.clone();
        raw = fix_config(&config_path, raw, said, &mut findings, context);
        config_changes = changed_settings_of(&before, &raw);
    }
    let settings = Settings::parse(&raw);
    let host = Some(settings.trimmed("HOST")).filter(|host| !host.is_empty());
    let env = Environment::new(settings.clone(), std::env::vars().collect());
    let env_map: HashMap<String, String> = env.exported().into_iter().collect();

    // 2. Static config checks.
    findings.extend(config_findings_without_log_level(&settings));
    findings.extend(trusted_ca_file_findings(
        &settings,
        &args.folder,
        context.now,
    ));
    findings.extend(own_certificate_findings(
        &settings,
        &args.folder,
        context.now,
    ));
    if let Some(shared) = shared_finding_of(&config_path, context.uid) {
        findings.push(Finding::warn(
            "config-readable-by-others",
            shared.message,
            shared.fix,
        ));
    }
    if crate::compose::env_file_links_to_config(&args.folder) {
        findings.extend(compose_env_file_findings(&raw));
    }
    match known_setting_names(&args.folder, &settings) {
        Some(known) => findings.extend(setting_name_findings(&settings, Some(&known))),
        None => findings.extend(not_read_findings(&settings)),
    }
    if !args.after_start {
        findings.extend(changed_default_findings(
            &raw,
            read_template_settings(&args.folder).as_ref(),
        ));
    }

    // 3. Docker, services, container runs, scale tiers, encryption mismatch, probe URLs, disks.
    let docker = collect_docker_and_disk_findings(
        args,
        &settings,
        &env,
        &raw,
        context,
        hooks,
        &mut findings,
    );

    // 4. LOG_LEVEL notes using active Compose services.
    findings.extend(log_level_findings_for(
        &settings,
        docker.compose_services.as_deref(),
        Some(&env_map),
    ));

    // 5. Ingress readiness, OTLP over gRPC, server health (or in-container fallback).
    let server = collect_ingress_and_server_findings(
        args,
        &settings,
        &env,
        &docker,
        context,
        hooks,
        &mut findings,
    )
    .await;

    // 6. Backup and doctor schedules, and offsite backup check.
    let system_effects = SystemScheduleEffects::from_system(&env_map);
    let sched_effects: &dyn ScheduleEffects = hooks.schedule_effects.unwrap_or(&system_effects);
    let backups = schedule_backups(
        &args.folder,
        &settings,
        &env_map,
        args.after_start || args.fix,
        server.are_scheduled_backups_on,
        sched_effects,
    );
    said.extend(backups.lines);
    findings.extend(backups.findings);

    let doctor_sched = schedule_doctor(
        &args.folder,
        &settings,
        &env_map,
        args.after_start || args.fix,
        sched_effects,
    );
    said.extend(doctor_sched.lines);
    findings.extend(doctor_sched.findings);

    if !args.after_start && docker.docker_works && args.every.is_none() {
        if let Some(offsite_finding) =
            offsite_finding_of(&settings, &args.folder, context.runner, context.now).await
        {
            findings.push(offsite_finding);
        }
    }

    // 7. Public HOST reachability, proxy headers, server-side address check, TLS certificate.
    let check_env = DoctorCheckEnv {
        args,
        settings: &settings,
        env: &env,
        context,
        hooks,
    };
    collect_public_reachability_and_tls_findings(&check_env, &docker, &server, &mut findings).await;

    // 8-9. --report / stopped notice to OneUptime Health, human output, --logs, --fix, --bundle.
    let report_inputs = ReportAndRenderInputs {
        args,
        options: &options,
        settings: &settings,
        env: &env,
        raw: &raw,
        config_path: &config_path,
        config_changes: &config_changes,
        docker: &docker,
        answer_json: server.answer_json.as_ref(),
        host: host.as_deref(),
        doctor_sched_mode: doctor_sched.mode,
    };
    let bundle_failed = report_and_render_doctor_outcome(
        &report_inputs,
        console,
        context,
        hooks,
        said,
        &mut findings,
    )
    .await;

    Ok(Checked::Done(Ended {
        findings,
        answer: server.answer_json,
        host,
        bundle_failed,
    }))
}

fn render_human(
    args: &DoctorArgs,
    findings: &[Finding],
    log_lines: &[String],
    said: &mut Vec<String>,
) {
    let of_level = |level: Level| findings.iter().filter(move |entry| entry.level == level);
    let problems: Vec<&Finding> = of_level(Level::Fix).chain(of_level(Level::Warn)).collect();
    let notes: Vec<&Finding> = of_level(Level::Note)
        .filter(|entry| {
            !args.after_failure
                && (!args.after_start || entry.is_reminder || entry.unchecked_count > 0)
        })
        .collect();
    let has_fix = problems.iter().any(|entry| entry.level == Level::Fix);
    let summary = summary_of(findings);

    if args.after_start {
        if problems.is_empty() {
            let unchecked = findings.iter().any(|entry| entry.unchecked_count > 0);
            said.push(format!("{} {summary}", if unchecked { NOTE } else { OK }));
            said.extend(notes.iter().map(|entry| entry.text()));
            return;
        }
        said.push("What needs attention on this server:".to_string());
    } else if !args.after_failure {
        said.push("Checking this OneUptime:".to_string());
    }

    let oks: Vec<&Finding> = if args.all {
        of_level(Level::Ok).collect()
    } else {
        Vec::new()
    };
    for entry in problems.iter().chain(notes.iter()).chain(oks.iter()) {
        said.push(entry.text());
    }
    said.extend(log_lines.iter().cloned());
    said.push(String::new());
    said.push(summary);

    if args.after_start {
        said.push("Run npm run doctor at any time to check again.".to_string());
        return;
    }
    if !problems.is_empty() {
        said.push(format!(
            "The Docker Compose guide has more: {DOCS_URL}#troubleshooting"
        ));
    }
    if args.after_failure {
        if has_fix {
            said.push(format!(
                "Fix what is marked {STOP}, then run npm start again."
            ));
        } else {
            said.push(format!(
                "Nothing marked {STOP} is in the way now: OneUptime may only have needed more time to start. Run npm start again."
            ));
        }
    }
}

fn request(
    method: reqwest::Method,
    url: String,
    host: &str,
    headers: Vec<(String, String)>,
) -> Request {
    Request {
        method,
        url,
        host: host.to_string(),
        headers,
        body: None,
        limit: 4 * 1024 * 1024,
        timeout: REQUEST_TIMEOUT,
        ca: None,
    }
}

/// `--fix`: the safe fixes made to config.env, which is kept as it was beside it.
fn fix_config(
    path: &Path,
    raw: String,
    said: &mut Vec<String>,
    findings: &mut Vec<Finding>,
    context: &mut DoctorContext<'_>,
) -> String {
    let fixed = apply_safe_config_fixes(&raw, context.make_secret);
    let made_private = make_private(path, context.uid);
    if let Some(made) = &made_private {
        let changed = usize::from(made.changed);
        said.push(format!(
            "  {} {}{}",
            [WARN, OK][changed],
            ["", "Fixed: "][changed],
            made.line
        ));
    }
    if fixed.fixes.is_empty() {
        if made_private.is_none() {
            said.push(format!(
                "  {OK} No safe automatic fixes were needed in {CONFIG_FILE}."
            ));
        }
        return raw;
    }
    match rewrite_config(path, &fixed.contents, context.now) {
        Ok(backup) => {
            for line in &fixed.fixes {
                said.push(format!("  {OK} Fixed: {line}"));
            }
            let name = backup
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            said.push(format!(
                "  {NOTE} Kept {CONFIG_FILE} as it was in {name}: copy it back to undo this."
            ));
            said.push(format!(
                "  {NOTE} Run npm start so running containers pick up the updated {CONFIG_FILE}."
            ));
            fixed.contents
        }
        Err(error) => {
            findings.push(Finding::fix(
                "config-not-written",
                format!(
                    "{CONFIG_FILE} could not be changed, so it is as it was: {}.",
                    not_written_reason_of(&error)
                ),
                not_written_fix_of(&error, "npm run doctor -- --fix"),
            ));
            raw
        }
    }
}

/// Doctor.js's `publicUrlOf`.
pub fn public_url_of(settings: &Settings) -> Option<String> {
    let host = settings.trimmed("HOST");
    if host.is_empty() {
        return None;
    }
    let https = settings.trimmed("HTTP_PROTOCOL") == "https";
    let protocol = if https { "https" } else { "http" };
    Some(format!("{protocol}://{host}"))
}

/// Doctor.js's `notReadyReasonOf`: what the ready check said, shortened.
pub fn not_ready_reason_of(asked: &Asked) -> Option<String> {
    let answer = asked.as_ref().ok().filter(|answer| answer.status != 200)?;
    let json = answer.json.as_ref()?;
    let said = ["message", "error"]
        .iter()
        .map(|key| {
            json.get(*key)
                .and_then(Value::as_str)
                .map_or_else(String::new, |text| {
                    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
                    collapsed
                        .strip_suffix('.')
                        .unwrap_or(&collapsed)
                        .to_string()
                })
        })
        .find(|value| !value.is_empty())?;
    Some(if said.chars().count() > NOT_READY_REASON_LENGTH {
        format!(
            "{}...",
            said.chars()
                .take(NOT_READY_REASON_LENGTH)
                .collect::<String>()
        )
    } else {
        said
    })
}

/// Doctor.js's `ingressFindings`.
pub fn ingress_finding(url: &str, ready: &Asked) -> Finding {
    if matches!(ready, Ok(answer) if answer.status == 200) {
        return Finding::ok("ingress-ready", format!("OneUptime answers at {url}."));
    }
    let words = server::answer_of(Some(ready));
    Finding::fix(
        "ingress-not-ready",
        match not_ready_reason_of(ready) {
            Some(reason) => format!("OneUptime is not ready at {url} on this server ({words}: {reason}), so nobody can use it."),
            None => format!("OneUptime does not answer at {url} on this server ({words}), so nobody can use it."),
        },
        "Check the services above. While OneUptime starts, this takes a few minutes; then run npm run doctor again.",
    )
}

/// Preflight.js's `versionNumbers`: major and minor of "v24.0.2".
fn version_numbers(text: &str) -> Option<(u64, u64)> {
    let text = text.trim();
    let text = text.strip_prefix('v').unwrap_or(text);
    let mut parts = text.split('.');
    let major = parts
        .next()
        .filter(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))?;
    let minor: String = parts
        .next()
        .unwrap_or("0")
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    Some((major.parse().ok()?, minor.parse().unwrap_or(0)))
}

/// Preflight.js's `dockerFailureOf` and DOCKER_MESSAGES: why Docker did not answer.
pub fn docker_unavailable_message(finished: &Finished) -> String {
    let text = format!("{}\n{}", finished.stderr, finished.stdout).to_lowercase();
    if finished.error.as_deref() == Some("not-found") {
        return format!("Docker is not installed. Install Docker Engine with its Compose plugin ({DOCKER_INSTALL_URL}), then run npm start again.");
    }
    // One that does not answer in time is not running (dockerFailureOf's ETIMEDOUT).
    let timed_out = finished.did_time_out();
    if !timed_out && text.contains("permission denied") {
        return "Docker is installed, but your user cannot use it. Add your user to the docker group with sudo usermod -aG docker $USER, sign out and back in, then run npm start again.".to_string();
    }
    if timed_out
        || [
            "cannot connect to the docker daemon",
            "is the docker daemon running",
            "error during connect",
        ]
        .iter()
        .any(|said| text.contains(said))
    {
        return "Docker is installed but not running. Start it, and have it start at every boot, with sudo systemctl enable --now docker, or open Docker Desktop, then run npm start again.".to_string();
    }
    let first = format!("{}\n{}", finished.stderr, finished.stdout)
        .split('\n')
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_string)
        .or_else(|| finished.error.clone())
        .unwrap_or_else(|| "no answer".to_string());
    format!("Docker did not answer ({first}). Check that it runs with docker info, then run npm start again.")
}

fn docker_findings_with_daemon(
    runner: &dyn Runner,
    folder: &Path,
) -> (Vec<Finding>, Option<(DaemonInfo, String)>) {
    let info = runner.run(
        &Command::new(
            "docker",
            [
                "info",
                "--format",
                "{{.ServerVersion}}|{{.MemTotal}}|{{.DockerRootDir}}|{{.Name}}|{{.SecurityOptions}}",
            ],
        )
        .cwd(folder.to_path_buf())
        .timeout(COMMAND_TIMEOUT),
    );
    if !info.succeeded() {
        return (
            vec![Finding::new(
                "docker-unavailable",
                Level::Fix,
                docker_unavailable_message(&info),
                None,
            )],
            None,
        );
    }
    let fields: Vec<&str> = info.stdout.trim().split('|').collect();
    let version = fields.first().copied().unwrap_or_default().to_string();
    let root = fields.get(2).copied().unwrap_or_default().to_string();
    let name = fields.get(3).copied().unwrap_or_default().to_string();
    let security = fields.get(4).copied().unwrap_or_default();
    let daemon = DaemonInfo {
        name,
        rootless: security.contains("rootless"),
    };
    let compose = runner.run(
        &Command::new("docker", ["compose", "version", "--short"])
            .cwd(folder.to_path_buf())
            .timeout(COMMAND_TIMEOUT),
    );
    let compose_version = if compose.succeeded() {
        compose.stdout.trim().to_string()
    } else {
        String::new()
    };
    if version_numbers(&compose_version).is_none_or(|(major, _)| major < 2) {
        return (
            vec![Finding::new(
                "docker-compose-missing",
                Level::Fix,
                format!("Docker Compose v2 is missing: Docker cannot run the docker compose command. Install the Docker Compose plugin ({COMPOSE_INSTALL_URL}), then run npm start again. The older docker-compose command is not enough."),
                None,
            )],
            Some((daemon, root)),
        );
    }
    let finding = match version_numbers(&version) {
        Some(numbers) if numbers < MINIMUM_DOCKER_VERSION => Finding::new(
            "docker-outdated",
            Level::Warn,
            format!("Docker {version} is older than OneUptime is tested with (20.10 and later). Update Docker if anything fails to start."),
            None,
        ),
        _ => Finding::ok(
            "docker-ok",
            format!(
                "Docker {version} with Docker Compose {}.",
                compose_version.trim_start_matches('v')
            ),
        ),
    };
    (vec![finding], Some((daemon, root)))
}

/// Preflight.js's `dockerFindings`, said as the doctor says them, and
/// Docker's root folder when it answered.
pub fn docker_findings(runner: &dyn Runner, folder: &Path) -> (Vec<Finding>, Option<String>) {
    let (findings, daemon) = docker_findings_with_daemon(runner, folder);
    (findings, daemon.map(|(_, root)| root))
}

/// DoctorInContainers.js's `diskOf`: (total, free) bytes from `df -Pk`.
pub fn disk_of(output: &str) -> Option<(u64, u64)> {
    disk_entry_of(output).map(|d| (d.total_bytes, d.free_bytes))
}

fn root_disk_findings_of(free_bytes: u64, total_bytes: u64, root: &str) -> Vec<Finding> {
    if free_bytes < MINIMUM_FREE_DISK_TO_RUN_BYTES {
        return vec![Finding::fix(
            "disk-low",
            format!(
                "The disk at {root}, where Docker keeps OneUptime's images and databases, is nearly full: {} MB free. The databases stop when it fills.",
                (free_bytes + 500_000) / 1_000_000
            ),
            FREE_DISK_FIX,
        )];
    }
    let make_room = format!(
        "free up space or give them a larger disk ({DATA_DISK_URL}), or OneUptime may stop when the disk fills."
    );
    if free_bytes < MINIMUM_FREE_DISK_BYTES {
        return vec![Finding::new(
            "disk-below-recommended",
            Level::Warn,
            format!(
                "Only {} free at {root}, where Docker keeps its images and data. OneUptime's images take about {IMAGES_SIZE_GB} GB and its databases grow with your data: {make_room}",
                gigabytes(free_bytes)
            ),
            None,
        )];
    }
    if total_bytes > 0 {
        let share = free_bytes as f64 / total_bytes as f64;
        if share < LOW_FREE_SHARE {
            return vec![Finding::new(
                "disk-share-low",
                Level::Warn,
                format!(
                    "Only {} free at {root}, {}% of its disk, where Docker keeps its images and data. OneUptime's databases grow with your data: {make_room}",
                    gigabytes(free_bytes),
                    (share * 100.0).floor() as u64
                ),
                None,
            )];
        }
    }
    vec![Finding::ok(
        "disk-ok",
        format!(
            "{} free for Docker's images and data.",
            gigabytes(free_bytes)
        ),
    )]
}

/// Doctor.js's `diskFindings`.
pub fn disk_findings(runner: &dyn Runner, root: &str) -> Vec<Finding> {
    if root.is_empty() {
        return Vec::new();
    }
    let df = runner.run(&Command::new("df", ["-Pk", root]).timeout(COMMAND_TIMEOUT));
    match df.succeeded().then(|| disk_of(&df.stdout)).flatten() {
        Some((total, free)) => root_disk_findings_of(free, total, root),
        None => Vec::new(),
    }
}

/// `BackupOffsiteCheck.js`: checks `BACKUP_OFFSITE_DESTINATION` when set in `config.env`.
async fn offsite_finding_of(
    settings: &Settings,
    folder: &Path,
    runner: &dyn Runner,
    now: DateTime<Utc>,
) -> Option<Finding> {
    const DETAIL_LINES: usize = 12;
    const TEST_TIMEOUT: Duration = Duration::from_secs(3 * 60);

    if settings.trimmed("BACKUP_OFFSITE_DESTINATION").is_empty() {
        return None;
    }

    let env = Environment::new(settings.clone(), std::env::vars().collect());
    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut input = Cursor::new(Vec::<u8>::new());
    let outcome = {
        let mut console = Console::new(&mut out, &mut err, &mut input);
        tokio::time::timeout(
            TEST_TIMEOUT,
            test_destination(&env, runner, folder, now, &mut console),
        )
        .await
    };

    let stderr_str = String::from_utf8_lossy(&err);
    let stdout_str = String::from_utf8_lossy(&out);
    let combined = redact_secrets(&format!("{stderr_str}\n{stdout_str}"), &env);
    let said: Vec<String> = combined
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect();
    let details: Vec<String> = if said.len() > DETAIL_LINES {
        said[said.len() - DETAIL_LINES..].to_vec()
    } else {
        said.clone()
    };

    match outcome {
        Ok(0) => {
            let tail = said.last().map(String::as_str).unwrap_or(
                "npm run backup wrote, read, listed and deleted a test file at BACKUP_OFFSITE_DESTINATION.",
            );
            Some(Finding::ok(
                "backup-offsite-ok",
                format!("Backups are copied off this server: {tail}"),
            ))
        }
        Ok(1) => {
            let mut finding = Finding::warn(
                "backup-offsite-failing",
                "npm run backup cannot copy backups off this server, to BACKUP_OFFSITE_DESTINATION: each backup stays on this server only, and each run ends with an error.",
                "Check BACKUP_OFFSITE_DESTINATION and the BACKUP_OFFSITE_* settings beside it in config.env, as the test says above, then run npm run doctor again.",
            );
            finding.details = details;
            Some(finding)
        }
        Ok(code) => {
            let why = if code == 2 {
                "Docker could not run the test".to_string()
            } else {
                format!("the test ended with exit status {code}")
            };
            let mut finding = Finding::note(
                "backup-offsite-unchecked",
                format!(
                    "Whether npm run backup can copy backups off this server, to BACKUP_OFFSITE_DESTINATION, could not be checked: {}.",
                    redact_secrets(&why, &env)
                ),
            );
            finding.details = details;
            Some(finding)
        }
        Err(_) => {
            let mut finding = Finding::note(
                "backup-offsite-unchecked",
                "Whether npm run backup can copy backups off this server, to BACKUP_OFFSITE_DESTINATION, could not be checked: the test took more than three minutes.",
            );
            finding.details = details;
            Some(finding)
        }
    }
}

/// Runs the doctor on this server, with its terminal; the exit code.
pub async fn main(args: &DoctorArgs) -> i32 {
    let (mut out, mut err) = (std::io::stdout(), std::io::stderr());
    let mut input = std::io::stdin().lock();
    let mut console = Console::new(&mut out, &mut err, &mut input);
    let mut make_secret = crate::secrets::generate_secret;
    let mut context = DoctorContext {
        runner: &crate::runner::SystemRunner,
        now: Utc::now(),
        uid: crate::files::current_uid(),
        make_secret: &mut make_secret,
    };
    run_with_hooks(args, &mut console, &mut context, &DoctorHooks::system()).await
}
