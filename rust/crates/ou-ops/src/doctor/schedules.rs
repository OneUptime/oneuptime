//! Scheduled backups (`BackupSchedule.js`), scheduled doctor host-check
//! reporting (`DoctorSchedule.js`), and posting host findings to OneUptime
//! Health (`HostChecksReport.js`).

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::Duration;

use ou_http_kit::cluster_key::{encode_cluster_key_header_value, CLUSTER_KEY_HEADER};
use serde_json::{json, Value};

use super::finding::Report;
use crate::console::OK;
use crate::http::{ask, Asked, Request, REQUEST_TIMEOUT};
use crate::ingress::ingress_of;
use crate::runner::{Command, Finished, Input, Runner, SystemRunner};
use crate::settings::{is_placeholder_value, Settings};

mod backup;
mod doctor_schedule;

pub use backup::{
    backup_schedule_settings_of, own_cron_job_of, schedule_backups, scheduled_time_of, time_of,
    BackupScheduleMode, BackupScheduleOutcome, TimeOfDay,
};
pub use doctor_schedule::{
    doctor_schedule_setting_of, schedule_doctor, scheduled_every_of, DoctorScheduleMode,
    DoctorScheduleOutcome, DoctorScheduleSetting,
};

// ============================================================================
// 1. HostChecksReport.js
// ============================================================================

/// Endpoint for posting host-side doctor reports (`HOST_CHECKS_PATH`).
pub const HOST_CHECKS_PATH: &str = "/api/admin/health/host-checks";
/// Tool name recorded on host-check reports (`HOST_CHECKS_TOOL`).
pub const HOST_CHECKS_TOOL: &str = "npm-run-doctor";
/// Host-checks source name (`HOST_CHECKS_SOURCE`).
pub const HOST_CHECKS_SOURCE: &str = "host";

/// Parses `5m`, `10m`, `15m`, `30m`, or `1h` into minutes (`everyMinutesOf`).
pub fn every_minutes_of(value: &str) -> Option<u32> {
    match value.trim().to_ascii_lowercase().as_str() {
        "5m" => Some(5),
        "10m" => Some(10),
        "15m" => Some(15),
        "30m" => Some(30),
        "1h" => Some(60),
        _ => None,
    }
}

/// Builds the JSON payload sent to `POST /api/admin/health/host-checks` (`hostChecksBodyOf`).
pub fn host_checks_body_of(report: &Report, every_minutes: Option<u32>) -> Value {
    let findings: Vec<Value> = report
        .findings
        .iter()
        .filter(|entry| {
            entry.source == "host"
                && matches!(
                    entry.level,
                    super::finding::Level::Fix | super::finding::Level::Warn
                )
        })
        .map(|entry| {
            json!({
                "id": entry.id,
                "level": entry.level,
                "source": entry.source,
                "component": entry.component,
                "title": entry.title,
                "fix": entry.fix,
                "details": [],
            })
        })
        .collect();
    let skipped: Vec<Value> = report
        .skipped
        .iter()
        .filter(|entry| entry.source == "host")
        .filter_map(|entry| serde_json::to_value(entry).ok())
        .collect();

    json!({
        "everyMinutes": every_minutes,
        "report": {
            "schemaVersion": report.schema_version,
            "tool": report.tool,
            "version": report.version,
            "checkedAt": report.checked_at,
            "target": {
                "kind": report.target.kind,
                "context": null,
                "namespace": null,
                "release": null,
                "folder": null,
                "host": null,
            },
            "findings": findings,
            "skipped": skipped,
            "summary": report.summary,
            "exitCode": report.exit_code,
        }
    })
}

/// Payload sent when `DOCTOR_SCHEDULE=off` and the server still awaits reports (`stoppedBodyOf`).
pub fn stopped_body_of() -> Value {
    json!({
        "stopped": true,
        "tool": HOST_CHECKS_TOOL,
    })
}

/// Whether the server's doctor response indicates it currently tracks host reports (`awaitsHostReports`).
pub fn awaits_host_reports(answer: Option<&Value>) -> bool {
    answer
        .and_then(|v| v.get("hostChecks"))
        .and_then(Value::as_array)
        .is_some_and(|lines| {
            lines
                .iter()
                .any(|line| line.get("source").and_then(Value::as_str) == Some(HOST_CHECKS_SOURCE))
        })
}

/// Outcome of posting host checks to OneUptime Health (`describeAnswer`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostChecksOutcome {
    pub told: bool,
    pub message: Option<String>,
    pub fix: Option<String>,
}

/// Translates the HTTP answer from `POST /api/admin/health/host-checks` (`describeAnswer`).
pub fn describe_host_checks_answer(answer: Option<&Asked>, ingress_url: &str) -> HostChecksOutcome {
    match answer {
        Some(Ok(ans)) if ans.status == 200 => HostChecksOutcome {
            told: true,
            message: None,
            fix: None,
        },
        None => HostChecksOutcome {
            told: false,
            message: Some(format!(
                "OneUptime did not answer at {ingress_url} (no answer), so OneUptime Health was not told what this run found."
            )),
            fix: Some("Start it with npm start: the next run tells it.".to_string()),
        },
        Some(Err(code)) => HostChecksOutcome {
            told: false,
            message: Some(format!(
                "OneUptime did not answer at {ingress_url} ({code}), so OneUptime Health was not told what this run found."
            )),
            fix: Some("Start it with npm start: the next run tells it.".to_string()),
        },
        Some(Ok(ans)) if ans.status == 404 => HostChecksOutcome {
            told: false,
            message: Some(
                "This OneUptime does not take the doctor's reports yet, so OneUptime Health does not show what this server sees."
                    .to_string(),
            ),
            fix: Some("Update it with npm run update: the next run tells it.".to_string()),
        },
        Some(Ok(ans)) if (400..500).contains(&ans.status) => HostChecksOutcome {
            told: false,
            message: Some(format!(
                "OneUptime did not take the report (HTTP {}), so OneUptime Health was not told what this run found.",
                ans.status
            )),
            fix: Some(
                "Check that ONEUPTIME_SECRET in config.env is the key OneUptime runs with: run npm start."
                    .to_string(),
            ),
        },
        Some(Ok(ans)) => HostChecksOutcome {
            told: false,
            message: Some(format!(
                "OneUptime could not keep the report (HTTP {}), so OneUptime Health was not told what this run found.",
                ans.status
            )),
            fix: Some("Run npm run doctor to see why.".to_string()),
        },
    }
}

/// Sends a host-checks report or stopped notice to OneUptime (`sendHostChecks`).
pub async fn send_host_checks(settings: &Settings, body: Value) -> HostChecksOutcome {
    let secret = settings.trimmed("ONEUPTIME_SECRET");
    if secret.is_empty() || is_placeholder_value(&secret) {
        return HostChecksOutcome {
            told: false,
            message: Some(
                "config.env has no ONEUPTIME_SECRET of its own, so OneUptime Health was not told what this run found."
                    .to_string(),
            ),
            fix: Some("Run npm start: it sets one.".to_string()),
        };
    }
    let ingress = ingress_of(settings);
    let key = encode_cluster_key_header_value(&secret).unwrap_or_default();
    let request = Request {
        method: reqwest::Method::POST,
        url: format!("{}{HOST_CHECKS_PATH}", ingress.url),
        host: ingress.host,
        headers: vec![(CLUSTER_KEY_HEADER.to_string(), key)],
        body: Some(body),
        limit: 64 * 1024,
        timeout: REQUEST_TIMEOUT,
        ca: None,
    };
    let answer = ask(&request).await;
    describe_host_checks_answer(Some(&answer), &ingress.url)
}

// ============================================================================
// 2. Shared schedule abstractions & effects (BackupSchedule.js & DoctorSchedule.js)
// ============================================================================

pub const BACKUP_SCHEDULE_NAME: &str = "oneuptime-backup";
pub const BACKUP_SYSTEMD_SERVICE: &str = "oneuptime-backup.service";
pub const BACKUP_SYSTEMD_TIMER: &str = "oneuptime-backup.timer";
pub const BACKUP_CRON_FILE: &str = "/etc/cron.d/oneuptime-backup";
pub const DEFAULT_BACKUP_TIME: &str = "03:00";

pub const DOCTOR_SCHEDULE_NAME: &str = "oneuptime-doctor";
pub const DOCTOR_SYSTEMD_SERVICE: &str = "oneuptime-doctor.service";
pub const DOCTOR_SYSTEMD_TIMER: &str = "oneuptime-doctor.timer";
pub const DOCTOR_CRON_FILE: &str = "/etc/cron.d/oneuptime-doctor";
pub const DEFAULT_DOCTOR_SCHEDULE: &str = "15m";

pub(super) const SYSTEMD_DIRECTORY: &str = "/etc/systemd/system";
pub(super) const CRON_DIRECTORY: &str = "/etc/cron.d";
pub(super) const DOCTOR_SCRIPT_REL: &str = "Scripts/Install/Doctor.js";
pub(super) const COMPOSE_FILE_NAME: &str = "docker-compose.yml";
const SCHEDULE_COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) const DOCKER_SETTINGS: [&str; 5] = [
    "DOCKER_HOST",
    "DOCKER_CONTEXT",
    "DOCKER_CONFIG",
    "DOCKER_CERT_PATH",
    "DOCKER_TLS_VERIFY",
];

const SYSTEM_PATH: [&str; 6] = [
    "/usr/local/sbin",
    "/usr/local/bin",
    "/usr/sbin",
    "/usr/bin",
    "/sbin",
    "/bin",
];

/// Host filesystem, OS, and scheduler interactions for [`schedule_backups`] and
/// [`schedule_doctor`], injectable in tests.
pub trait ScheduleEffects {
    fn platform(&self) -> &str;
    fn is_root(&self) -> bool;
    fn user(&self) -> &str;
    fn home(&self) -> &str;
    fn sudo_user(&self) -> &str;
    fn exec_path(&self) -> &str;
    fn exists(&self, path: &Path) -> bool;
    fn read(&self, path: &Path) -> Option<String>;
    fn list(&self, dir: &Path) -> Vec<String>;
    fn write(&self, path: &Path, text: &str) -> Result<(), String>;
    fn remove(&self, path: &Path) -> Result<(), String>;
    fn which(&self, name: &str, path_env: &str) -> Option<String>;
    fn run(&self, program: &str, args: &[&str], input: Option<&str>) -> Finished;
    fn is_cron_running(&self) -> Option<bool>;
}

/// Real host implementation of [`ScheduleEffects`].
#[derive(Debug, Clone)]
pub struct SystemScheduleEffects {
    platform: String,
    is_root: bool,
    user: String,
    home: String,
    sudo_user: String,
    exec_path: String,
}

impl SystemScheduleEffects {
    pub fn from_system(env: &HashMap<String, String>) -> Self {
        let is_root = crate::files::current_uid() == Some(0);
        let user = env
            .get("USER")
            .or_else(|| env.get("LOGNAME"))
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| {
                if is_root {
                    "root".to_string()
                } else {
                    "user".to_string()
                }
            });
        let home = env
            .get("HOME")
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| "/root".to_string());
        let sudo_user = env.get("SUDO_USER").cloned().unwrap_or_default();
        let exec_path = std::env::current_exe()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| "/usr/bin/node".to_string());
        let platform = match std::env::consts::OS {
            "macos" => "darwin",
            other => other,
        }
        .to_string();
        Self {
            platform,
            is_root,
            user,
            home,
            sudo_user,
            exec_path,
        }
    }
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn default_is_cron_running() -> Option<bool> {
    let entries = fs::read_dir("/proc").ok()?;
    let mut read_any = false;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str() else {
            continue;
        };
        if pid.is_empty() || !pid.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let comm_path = entry.path().join("comm");
        let Ok(comm) = fs::read_to_string(&comm_path) else {
            continue;
        };
        read_any = true;
        let comm = comm.trim();
        if matches!(comm, "cron" | "crond" | "fcron" | "dcron" | "cronie") {
            return Some(true);
        }
        if comm == "busybox" {
            if let Ok(cmdline) = fs::read_to_string(entry.path().join("cmdline")) {
                if cmdline.contains("crond") {
                    return Some(true);
                }
            }
        }
    }
    read_any.then_some(false)
}

impl ScheduleEffects for SystemScheduleEffects {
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
        path.exists()
    }

    fn read(&self, path: &Path) -> Option<String> {
        fs::read_to_string(path).ok()
    }

    fn list(&self, dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .ok()
            .map(|iter| {
                iter.flatten()
                    .filter_map(|e| e.file_name().to_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn write(&self, path: &Path, text: &str) -> Result<(), String> {
        fs::write(path, text).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o644));
        }
        Ok(())
    }

    fn remove(&self, path: &Path) -> Result<(), String> {
        fs::remove_file(path).map_err(|e| e.to_string())
    }

    fn which(&self, name: &str, path_env: &str) -> Option<String> {
        for dir in path_env.split(':') {
            if dir.is_empty() {
                continue;
            }
            let candidate = Path::new(dir).join(name);
            if is_executable_file(&candidate) {
                return Some(candidate.display().to_string());
            }
        }
        None
    }

    fn run(&self, program: &str, args: &[&str], input: Option<&str>) -> Finished {
        let mut cmd = Command::new(program, args.iter().copied()).timeout(SCHEDULE_COMMAND_TIMEOUT);
        if let Some(bytes) = input {
            cmd = cmd.stdin(Input::Bytes(bytes.as_bytes().to_vec()));
        }
        SystemRunner.run(&cmd)
    }

    fn is_cron_running(&self) -> Option<bool> {
        default_is_cron_running()
    }
}

pub(super) fn is_schedulable_folder(folder: &str) -> bool {
    folder.starts_with('/')
        && folder.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b' ' | b'.' | b'_' | b'@' | b'+' | b',' | b'~' | b':' | b'=' | b'/' | b'-'
                )
        })
}

pub(super) fn is_schedulable_value(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'.' | b'_' | b'@' | b'+' | b',' | b'~' | b':' | b'=' | b'/' | b'-'
                )
        })
}

/// Quotes a word for `/bin/sh` (`BackupSchedule.js::shellWord`).
pub fn shell_word(value: &str) -> String {
    let safe = !value.is_empty()
        && value.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'_' | b'@' | b'+' | b'=' | b':' | b',' | b'.' | b'/' | b'-'
                )
        });
    if safe {
        value.to_string()
    } else {
        format!("'{}'", value.replace('\'', "'\"'\"'"))
    }
}

pub(super) fn systemd_word(value: &str) -> String {
    if value.contains(' ') {
        format!("\"{value}\"")
    } else {
        value.to_string()
    }
}

/// Builds the PATH used by scheduled runs (`schedulePathOf`).
pub fn schedule_path_of(node_path: &str, docker_path: Option<&str>) -> String {
    let mut folders: Vec<String> = Vec::new();
    for bin in [Some(node_path), docker_path].into_iter().flatten() {
        let p = Path::new(bin);
        if p.is_absolute() {
            if let Some(parent) = p.parent().and_then(|d| d.to_str()) {
                if !folders.iter().any(|f| f == parent) {
                    folders.push(parent.to_string());
                }
            }
        }
    }
    for sys in SYSTEM_PATH {
        if !folders.iter().any(|f| f == sys) {
            folders.push(sys.to_string());
        }
    }
    folders.join(":")
}

pub(super) fn shown_short(value: &str, limit: usize) -> String {
    if value.chars().count() > limit {
        format!("{}...", value.chars().take(limit).collect::<String>())
    } else {
        value.to_string()
    }
}

pub(super) fn said_by(result: &Finished) -> String {
    if let Some(error) = &result.error {
        return error.clone();
    }
    let combined = format!("{} {}", result.stderr, result.stdout);
    let collapsed = combined.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        format!("exit {}", result.code())
    } else {
        shown_short(&collapsed, 160)
            .trim_end_matches('.')
            .to_string()
    }
}

pub(super) fn read_crontab(
    effects: &dyn ScheduleEffects,
    user: Option<&str>,
) -> Result<String, String> {
    let args: Vec<&str> = match user {
        Some(u) => vec!["-l", "-u", u],
        None => vec!["-l"],
    };
    let result = effects.run("crontab", &args, None);
    if result.succeeded() {
        return Ok(result.stdout);
    }
    let combined = format!("{}{}", result.stderr, result.stdout).to_ascii_lowercase();
    if result.error.is_none() && combined.contains("no crontab for") {
        return Ok(String::new());
    }
    Err(said_by(&result))
}

pub(super) fn write_crontab(
    effects: &dyn ScheduleEffects,
    user: Option<&str>,
    text: &str,
) -> Finished {
    let args: Vec<&str> = match user {
        Some(u) => vec!["-u", u, "-"],
        None => vec!["-"],
    };
    effects.run("crontab", &args, Some(text))
}

/// Extracts `PATH=...` from a systemd unit or cron line (`scheduledPathOf`).
pub fn scheduled_path_of(text: &str) -> Option<String> {
    for line in text.split('\n') {
        let mut rest = line;
        while let Some(pos) = rest.find("PATH=") {
            let valid_before = pos == 0
                || rest[..pos].ends_with("Environment=")
                || rest[..pos].chars().last().is_some_and(char::is_whitespace);
            rest = &rest[pos + "PATH=".len()..];
            if !valid_before {
                continue;
            }
            if let Some(quoted) = rest.strip_prefix('\'') {
                if let Some(end) = quoted.find('\'') {
                    return Some(quoted[..end].to_string());
                }
            } else {
                let end = rest
                    .find(|c: char| c.is_whitespace() || c == '\'')
                    .unwrap_or(rest.len());
                if end > 0 {
                    return Some(rest[..end].to_string());
                }
            }
        }
    }
    None
}

pub(super) fn changed_line(text: &str) -> String {
    format!("  {OK} {text}")
}

/// Inserts or replaces a crontab block for `folder` (`crontabWith`).
pub fn crontab_with_block(
    text: &str,
    begin_line: &str,
    end_line: &str,
    block: &[String],
) -> String {
    let mut lines: Vec<String> = if text.is_empty() {
        Vec::new()
    } else {
        text.strip_suffix('\n')
            .unwrap_or(text)
            .split('\n')
            .map(str::to_string)
            .collect()
    };
    if let Some(begin) = lines.iter().position(|l| l == begin_line) {
        if let Some(rel_end) = lines[begin..].iter().position(|l| l == end_line) {
            let end = begin + rel_end;
            lines.splice(begin..=end, block.iter().cloned());
            return format!("{}\n", lines.join("\n"));
        }
    }
    lines.extend(block.iter().cloned());
    format!("{}\n", lines.join("\n"))
}

/// Removes a crontab block for `folder` (`crontabWithout`).
pub fn crontab_without_block(text: &str, begin_line: &str, end_line: &str) -> String {
    let mut lines: Vec<String> = if text.is_empty() {
        Vec::new()
    } else {
        text.strip_suffix('\n')
            .unwrap_or(text)
            .split('\n')
            .map(str::to_string)
            .collect()
    };
    if let Some(begin) = lines.iter().position(|l| l == begin_line) {
        if let Some(rel_end) = lines[begin..].iter().position(|l| l == end_line) {
            lines.splice(begin..=begin + rel_end, std::iter::empty());
        }
    }
    if lines.is_empty() {
        String::new()
    } else {
        format!("{}\n", lines.join("\n"))
    }
}

pub(super) struct ScheduleFiles {
    pub(super) systemd_service: String,
    pub(super) systemd_timer: String,
    pub(super) cron: String,
    pub(super) crontab_block: Vec<String>,
}

#[derive(Debug, Clone)]
pub(super) enum SchedulePlaceKind {
    Systemd {
        service: Option<String>,
        timer: Option<String>,
        written_folder: Option<String>,
    },
    Cron {
        text: String,
        written_folder: Option<String>,
    },
    Crontab {
        user: Option<String>,
        text: Option<String>,
        error: Option<String>,
        block: Option<Vec<String>>,
    },
}

#[derive(Debug, Clone)]
pub(super) struct SchedulePlace {
    pub(super) label: String,
    pub(super) kind: SchedulePlaceKind,
}

impl SchedulePlace {
    pub(super) fn is_systemd(&self) -> bool {
        matches!(self.kind, SchedulePlaceKind::Systemd { .. })
    }

    pub(super) fn is_cron(&self) -> bool {
        matches!(self.kind, SchedulePlaceKind::Cron { .. })
    }

    pub(super) fn can_write(&self, effects: &dyn ScheduleEffects) -> bool {
        match &self.kind {
            SchedulePlaceKind::Crontab { error, .. } => error.is_none(),
            _ => effects.is_root(),
        }
    }

    pub(super) fn written_folder(&self) -> Option<&str> {
        match &self.kind {
            SchedulePlaceKind::Systemd { written_folder, .. }
            | SchedulePlaceKind::Cron { written_folder, .. } => written_folder.as_deref(),
            SchedulePlaceKind::Crontab { .. } => None,
        }
    }

    pub(super) fn text(&self) -> String {
        match &self.kind {
            SchedulePlaceKind::Systemd { service, timer, .. } => format!(
                "{}\n{}",
                service.as_deref().unwrap_or_default(),
                timer.as_deref().unwrap_or_default()
            ),
            SchedulePlaceKind::Cron { text, .. } => text.clone(),
            SchedulePlaceKind::Crontab { block, .. } => {
                block.as_ref().map(|b| b.join("\n")).unwrap_or_default()
            }
        }
    }
}
