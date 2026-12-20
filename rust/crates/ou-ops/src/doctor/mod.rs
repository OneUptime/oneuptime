//! `oneuptime doctor`: `npm run doctor` (Scripts/Install/Doctor.js) on a
//! Docker Compose install. It reads config.env, checks Docker, every service's
//! container (stopped, restarting, killed for memory, unhealthy or starting,
//! with the last lines of its log: [`services`]), the disk and the ingress,
//! asks OneUptime how it is with the cluster-key header, prints what it found
//! as Node does, or reports it as JSON (DoctorReport.schema.json), and exits 1
//! when something is marked ✗, 2 when it could not run. Each command it runs
//! gives up after 30 seconds, as Doctor.js's do.

pub mod config_checks;
pub mod finding;
pub mod kubernetes;
pub mod quickstart;
pub mod server;
pub mod services;

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use ou_http_kit::cluster_key::{encode_cluster_key_header_value, CLUSTER_KEY_HEADER};

use self::config_checks::{
    apply_safe_config_fixes, compose_env_file_findings, config_findings, not_read_findings,
    DOCS_URL,
};
use self::finding::{
    quiet_lines_of, report_finding_of, summary_of, Finding, Level, Report, Target,
};
use self::server::{products_findings, server_findings, skipped_of, without_findings_said};
use self::services::{services_check, COMMAND_TIMEOUT};
use crate::console::{Console, NOTE, OK, WARN};
use crate::files::{
    make_private, not_written_fix_of, not_written_reason_of, rewrite_config, shared_finding_of,
    unreadable_finding_of,
};
use crate::http::{ask, Asked, Request, REQUEST_TIMEOUT};
use crate::ingress::ingress_of;
use crate::offsite::{redact_secrets, test_destination};
use crate::runner::{Command, Finished, Runner};
use crate::settings::{is_placeholder_value, Environment, Settings};
use crate::CONFIG_FILE;

/// Where OneUptime says how it is.
pub const DOCTOR_PATH: &str = "/api/admin/health/doctor";
/// Where the ingress says whether OneUptime is ready.
pub const READY_PATH: &str = "/status/ready";
/// Below this, the databases soon stop (Doctor.js MINIMUM_FREE_DISK_TO_RUN_BYTES).
pub const MINIMUM_FREE_DISK_TO_RUN_BYTES: u64 = 2_000_000_000;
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
    /// Make the safe fixes to config.env first.
    #[arg(long)]
    pub fix: bool,
    /// As npm start runs it, after starting OneUptime: never exits 1.
    #[arg(long = "after-start")]
    pub after_start: bool,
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

/// How a run ended: its findings, the server's answer, HOST.
struct Ended {
    findings: Vec<Finding>,
    answer: Option<serde_json::Value>,
    host: Option<String>,
}

/// Runs the doctor; the exit code.
pub async fn run(
    args: &DoctorArgs,
    console: &mut Console<'_>,
    context: &mut DoctorContext<'_>,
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
    let outcome = check(args, &mut said, context).await;
    let (code, ended) = match outcome {
        Ok(Checked::Stopped(code, entry)) => {
            said.push(entry.text());
            (
                code,
                Ended {
                    findings: vec![entry],
                    answer: None,
                    host: None,
                },
            )
        }
        Ok(Checked::Done(ended)) => (finish(args, &ended, &mut said), ended),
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

/// Doctor.js's `composeReportOf`.
fn report_of(args: &DoctorArgs, now: DateTime<Utc>, ended: &Ended, code: i32) -> Report {
    let version = ended
        .answer
        .as_ref()
        .and_then(|answer| answer.get("version"))
        .and_then(|version| version.get("current"))
        .and_then(serde_json::Value::as_str)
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
    std::fs::canonicalize(folder)
        .unwrap_or_else(|_| folder.to_path_buf())
        .display()
        .to_string()
}

fn stopped(code: i32, entry: Finding) -> Result<Checked, String> {
    Ok(Checked::Stopped(code, entry))
}

async fn check(
    args: &DoctorArgs,
    said: &mut Vec<String>,
    context: &mut DoctorContext<'_>,
) -> Result<Checked, String> {
    if args.fix && (args.json || args.quiet) {
        return stopped(2, Finding::fix(
            "doctor-option-invalid",
            format!("--fix asks before each fix it makes, and says what it changed, so it does not run with {}.", if args.json { "--json" } else { "--quiet" }),
            "Run npm run doctor -- --fix on its own, then check again.",
        ));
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
    let mut raw = std::fs::read_to_string(&config_path).map_err(|error| error.to_string())?;
    let mut findings: Vec<Finding> = Vec::new();
    if args.fix {
        raw = fix_config(&config_path, raw, said, &mut findings, context);
    }
    let settings = Settings::parse(&raw);
    let host = Some(settings.trimmed("HOST")).filter(|host| !host.is_empty());
    findings.extend(config_findings(&settings));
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
    // A setting config.env sets that nothing reads (Doctor.js's settingNameFindings, #14400).
    findings.extend(not_read_findings(&settings));
    if !args.after_start {
        let (docker, root_directory) = docker_findings(context.runner, &args.folder);
        let docker_works =
            root_directory.is_some() && !docker.iter().any(|entry| entry.level == Level::Fix);
        findings.extend(docker);
        if docker_works {
            // Every service of the install, as npm start runs them.
            let env = Environment::new(settings.clone(), std::env::vars().collect());
            findings.extend(services_check(context.runner, &args.folder, &env));
        }
        if let Some(root) = root_directory.filter(|_| docker_works) {
            findings.extend(disk_findings(context.runner, &root));
        }
        if docker_works {
            if let Some(offsite_finding) =
                offsite_finding_of(&settings, &args.folder, context.runner, context.now).await
            {
                findings.push(offsite_finding);
            }
        }
    }
    let ingress = ingress_of(&settings);
    let ready = ask(&request(
        reqwest::Method::GET,
        format!("{}{READY_PATH}", ingress.url),
        &ingress.host,
        Vec::new(),
    ))
    .await;
    findings.push(ingress_finding(&ingress.url, &ready));
    let secret = settings.trimmed("ONEUPTIME_SECRET");
    let mut answer_json = None;
    if matches!(&ready, Ok(answer) if answer.status == 200)
        && !secret.is_empty()
        && !is_placeholder_value(&secret)
    {
        // A placeholder or an empty key is never sent, so it always encodes.
        let key = encode_cluster_key_header_value(&secret).unwrap_or_default();
        let asked = ask(&request(
            reqwest::Method::POST,
            format!("{}{DOCTOR_PATH}", ingress.url),
            &ingress.host,
            vec![(CLUSTER_KEY_HEADER.to_string(), key)],
        ))
        .await;
        let public_url = public_url_of(&settings);
        let asked = without_findings_said(Some(asked), &findings);
        findings.extend(server_findings(
            asked.as_ref(),
            public_url.as_deref(),
            &settings.trimmed("ONEUPTIME_SECRET_FILE"),
        ));
        if let Some(Ok(answer)) = &asked {
            if answer.status == 200 {
                if let Some(json) = &answer.json {
                    findings.extend(products_findings(
                        json.get("products"),
                        public_url.as_deref(),
                    ));
                    answer_json = Some(json.clone());
                }
            }
        }
    }
    Ok(Checked::Done(Ended {
        findings,
        answer: answer_json,
        host,
    }))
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
                .and_then(serde_json::Value::as_str)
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

/// Preflight.js's `dockerFindings`, said as the doctor says them, and
/// Docker's root folder when it answered.
pub fn docker_findings(runner: &dyn Runner, folder: &Path) -> (Vec<Finding>, Option<String>) {
    let info = runner.run(&Command::new("docker", ["info", "--format", "{{.ServerVersion}}|{{.MemTotal}}|{{.DockerRootDir}}|{{.Name}}|{{.SecurityOptions}}"]).cwd(folder.to_path_buf()).timeout(COMMAND_TIMEOUT));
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
        return (vec![Finding::new("docker-compose-missing", Level::Fix, format!("Docker Compose v2 is missing: Docker cannot run the docker compose command. Install the Docker Compose plugin ({COMPOSE_INSTALL_URL}), then run npm start again. The older docker-compose command is not enough."), None)], Some(root));
    }
    let finding = match version_numbers(&version) {
        Some(numbers) if numbers < MINIMUM_DOCKER_VERSION => Finding::new("docker-outdated", Level::Warn, format!("Docker {version} is older than OneUptime is tested with (20.10 and later). Update Docker if anything fails to start."), None),
        _ => Finding::ok("docker-ok", format!("Docker {version} with Docker Compose {}.", compose_version.trim_start_matches('v'))),
    };
    (vec![finding], Some(root))
}

/// DoctorInContainers.js's `diskOf`: (total, free) bytes from `df -Pk`.
pub fn disk_of(output: &str) -> Option<(u64, u64)> {
    let lines: Vec<&str> = output.trim().split('\n').collect();
    let fields: Vec<&str> = lines
        .last()
        .copied()
        .unwrap_or_default()
        .split_whitespace()
        .collect();
    if lines.len() < 2 || fields.len() < 6 {
        return None;
    }
    let total: u64 = fields[1].parse().ok()?;
    let free: u64 = fields[3].parse().ok()?;
    Some((total * 1024, free * 1024))
}

/// Doctor.js's `diskFindings`, of its low disk alone.
pub fn disk_findings(runner: &dyn Runner, root: &str) -> Vec<Finding> {
    if root.is_empty() {
        return Vec::new();
    }
    let df = runner.run(&Command::new("df", ["-Pk", root]).timeout(COMMAND_TIMEOUT));
    match df.succeeded().then(|| disk_of(&df.stdout)).flatten() {
        Some((_, free)) if free < MINIMUM_FREE_DISK_TO_RUN_BYTES => vec![Finding::fix(
            "disk-low",
            format!("The disk at {root}, where Docker keeps OneUptime's images and databases, is nearly full: {} MB free. The databases stop when it fills.", (free + 500_000) / 1_000_000),
            FREE_DISK_FIX,
        )],
        _ => Vec::new(),
    }
}

/// What the doctor prints after its checks, and its exit code.
fn finish(args: &DoctorArgs, ended: &Ended, said: &mut Vec<String>) -> i32 {
    let findings = &ended.findings;
    let of_level = |level: Level| findings.iter().filter(move |entry| entry.level == level);
    let problems: Vec<&Finding> = of_level(Level::Fix).chain(of_level(Level::Warn)).collect();
    let notes: Vec<&Finding> = of_level(Level::Note)
        .filter(|entry| !args.after_start || entry.unchecked_count > 0)
        .collect();
    let has_fix = problems.iter().any(|entry| entry.level == Level::Fix);
    let summary = summary_of(findings);
    if args.json || args.quiet {
        return i32::from(!args.after_start && has_fix);
    }
    if args.after_start {
        if problems.is_empty() {
            let unchecked = findings.iter().any(|entry| entry.unchecked_count > 0);
            said.push(format!("{} {summary}", if unchecked { NOTE } else { OK }));
            said.extend(notes.iter().map(|entry| entry.text()));
            return 0;
        }
        said.push("What needs attention on this server:".to_string());
    } else {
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
    said.push(String::new());
    said.push(summary);
    if args.after_start {
        said.push("Run npm run doctor at any time to check again.".to_string());
        return 0;
    }
    if !problems.is_empty() {
        said.push(format!(
            "The Docker Compose guide has more: {DOCS_URL}#troubleshooting"
        ));
    }
    i32::from(has_fix)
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
    run(args, &mut console, &mut context).await
}
