//! Scheduled backups (`BackupSchedule.js`), scheduled doctor host-check
//! reporting (`DoctorSchedule.js`), and posting host findings to OneUptime
//! Health (`HostChecksReport.js`).

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use ou_http_kit::cluster_key::{encode_cluster_key_header_value, CLUSTER_KEY_HEADER};
use serde_json::{json, Value};

use super::finding::{Finding, Report};
use crate::console::OK;
use crate::http::{ask, Asked, Request, REQUEST_TIMEOUT};
use crate::ingress::ingress_of;
use crate::runner::{Command, Finished, Input, Runner, SystemRunner};
use crate::settings::{is_placeholder_value, Settings};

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

const SYSTEMD_DIRECTORY: &str = "/etc/systemd/system";
const CRON_DIRECTORY: &str = "/etc/cron.d";
const DOCTOR_SCRIPT_REL: &str = "Scripts/Install/Doctor.js";
const COMPOSE_FILE_NAME: &str = "docker-compose.yml";
const SCHEDULE_COMMAND_TIMEOUT: Duration = Duration::from_secs(30);

const DOCKER_SETTINGS: [&str; 5] = [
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

fn is_schedulable_folder(folder: &str) -> bool {
    folder.starts_with('/')
        && folder.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b' ' | b'.' | b'_' | b'@' | b'+' | b',' | b'~' | b':' | b'=' | b'/' | b'-'
                )
        })
}

fn is_schedulable_value(value: &str) -> bool {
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

fn systemd_word(value: &str) -> String {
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

fn shown_short(value: &str, limit: usize) -> String {
    if value.chars().count() > limit {
        format!("{}...", value.chars().take(limit).collect::<String>())
    } else {
        value.to_string()
    }
}

fn said_by(result: &Finished) -> String {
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

fn read_crontab(effects: &dyn ScheduleEffects, user: Option<&str>) -> Result<String, String> {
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

fn write_crontab(effects: &dyn ScheduleEffects, user: Option<&str>, text: &str) -> Finished {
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

fn changed_line(text: &str) -> String {
    format!("  {OK} {text}")
}

// ============================================================================
// 3. BackupSchedule.js
// ============================================================================

/// Parsed `HH:MM` schedule time (`BackupSchedule.js::timeOf`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeOfDay {
    pub hour: u8,
    pub minute: u8,
    pub text: String,
}

/// Parses `HH:MM` or `H:MM` into a [`TimeOfDay`].
pub fn time_of(value: &str) -> Option<TimeOfDay> {
    let (h_str, m_str) = value.split_once(':')?;
    if !(1..=2).contains(&h_str.len())
        || m_str.len() != 2
        || !h_str.bytes().all(|b| b.is_ascii_digit())
        || !m_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let hour: u8 = h_str.parse().ok()?;
    let minute: u8 = m_str.parse().ok()?;
    if hour > 23 || minute > 59 {
        return None;
    }
    Some(TimeOfDay {
        hour,
        minute,
        text: format!("{hour:02}:{minute:02}"),
    })
}

/// Parsed `BACKUP_SCHEDULE` / `BACKUP_AT`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackupScheduleMode {
    Daily,
    Off,
    Invalid,
}

/// Result of [`schedule_backups`].
#[derive(Debug, Clone, Default)]
pub struct BackupScheduleOutcome {
    pub lines: Vec<String>,
    pub findings: Vec<Finding>,
}

/// Parsed `BACKUP_SCHEDULE` & `BACKUP_AT` settings (`scheduleSettingsOf`).
pub fn backup_schedule_settings_of(
    settings: &Settings,
) -> (BackupScheduleMode, TimeOfDay, Vec<(String, String)>) {
    let schedule = settings.trimmed("BACKUP_SCHEDULE");
    let at = settings.trimmed("BACKUP_AT");
    let mut problems = Vec::new();
    let mode = if schedule.eq_ignore_ascii_case("off") {
        BackupScheduleMode::Off
    } else if !schedule.is_empty() && !schedule.eq_ignore_ascii_case("daily") {
        problems.push((
            format!(
                "BACKUP_SCHEDULE is \"{}\" in config.env, which is neither daily nor off, so npm start left the backup schedule as it was.",
                shown_short(&schedule, 40)
            ),
            "Set BACKUP_SCHEDULE=daily (or off) in config.env, and run npm start.".to_string(),
        ));
        BackupScheduleMode::Invalid
    } else {
        BackupScheduleMode::Daily
    };
    let time = match time_of(if at.is_empty() {
        DEFAULT_BACKUP_TIME
    } else {
        &at
    }) {
        Some(t) => t,
        None => {
            problems.push((
                format!(
                    "BACKUP_AT is \"{}\" in config.env, which is no time of day, so backups run at {DEFAULT_BACKUP_TIME}.",
                    shown_short(&at, 40)
                ),
                "Set BACKUP_AT to a time such as 03:00 in config.env, and run npm start."
                    .to_string(),
            ));
            TimeOfDay {
                hour: 3,
                minute: 0,
                text: DEFAULT_BACKUP_TIME.to_string(),
            }
        }
    };
    (mode, time, problems)
}

fn backup_written_for_of(text: &str) -> Option<String> {
    let first = text.split('\n').next()?;
    let rest = first.strip_prefix("# Written by npm start for ")?;
    let folder = rest.strip_suffix(", from BACKUP_SCHEDULE and BACKUP_AT in its config.env.")?;
    (!folder.is_empty()).then(|| folder.to_string())
}

fn backup_crontab_block_of(lines: &[String], folder: &str) -> Option<(usize, usize)> {
    let begin_line = format!(
        "# BEGIN OneUptime backup of {folder} (npm start writes this from BACKUP_SCHEDULE and BACKUP_AT in config.env)"
    );
    let end_line = format!("# END OneUptime backup of {folder}");
    let begin = lines.iter().position(|l| l == &begin_line)?;
    let end = lines[begin..].iter().position(|l| l == &end_line)?;
    Some((begin, begin + end))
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

fn backup_without_blocks(text: &str) -> String {
    let mut kept = Vec::new();
    let mut in_block = false;
    for line in text.split('\n') {
        if line.starts_with("# BEGIN OneUptime backup of ")
            && line.ends_with(
                " (npm start writes this from BACKUP_SCHEDULE and BACKUP_AT in config.env)",
            )
        {
            in_block = true;
        } else if in_block && line.starts_with("# END OneUptime backup of ") {
            in_block = false;
        } else if !in_block {
            kept.push(line);
        }
    }
    kept.join("\n")
}

fn mentions_backup_command(line: &str) -> bool {
    if line.contains("backup.sh") {
        return true;
    }
    let words: Vec<&str> = line.split_whitespace().collect();
    words
        .windows(3)
        .any(|w| w[0] == "npm" && matches!(w[1], "run" | "run-script") && w[2] == "backup")
}

fn names_folder_in_cron(line: &str, candidates: &[String]) -> bool {
    let is_delim_before =
        |c: char| c.is_whitespace() || matches!(c, '\'' | '"' | '=' | ';' | '&' | '|' | '(');
    let is_delim_after =
        |c: char| c.is_whitespace() || matches!(c, '\'' | '"' | '/' | ';' | '&' | '|' | ')');
    candidates.iter().any(|cand| {
        line.match_indices(cand.as_str()).any(|(at, _)| {
            let before_ok = at == 0 || line[..at].chars().last().is_some_and(is_delim_before);
            let after = at + cand.len();
            let after_ok =
                after >= line.len() || line[after..].chars().next().is_some_and(is_delim_after);
            before_ok && after_ok
        })
    })
}

/// Finds an operator-written cron job backing up `folder` (`ownCronJobOf`).
pub fn own_cron_job_of(text: &str, folder: &str, home: &str) -> Option<String> {
    let mut candidates = vec![folder.to_string(), format!("cd {folder}")];
    if !home.is_empty() {
        if let Ok(rel) = Path::new(folder).strip_prefix(home) {
            if let Some(rel_str) = rel.to_str().filter(|s| !s.is_empty()) {
                candidates.push(format!("~/{rel_str}"));
                candidates.push(format!("$HOME/{rel_str}"));
                candidates.push(format!("${{HOME}}/{rel_str}"));
                candidates.push(format!("cd {rel_str}"));
                candidates.push(format!("cd '{rel_str}'"));
                candidates.push(format!("cd \"{rel_str}\""));
            }
        }
    }
    for raw in backup_without_blocks(text).split('\n') {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((lhs, _)) = line.split_once('=') {
            let lhs = lhs.trim();
            if !lhs.is_empty()
                && lhs
                    .bytes()
                    .next()
                    .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
                && lhs.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                continue;
            }
        }
        if mentions_backup_command(line) && names_folder_in_cron(line, &candidates) {
            return Some(line.to_string());
        }
    }
    None
}

/// Extracts `HH:MM` from a backup systemd timer or cron line (`scheduledTimeOf`).
pub fn scheduled_time_of(text: &str) -> Option<String> {
    for line in text.split('\n') {
        if let Some(rest) = line.strip_prefix("OnCalendar=*-*-* ") {
            if let Some(hm) = rest.strip_suffix(":00") {
                if let Some(t) = time_of(hm) {
                    return Some(t.text);
                }
            }
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 6 && parts[2] == "*" && parts[3] == "*" && parts[4] == "*" {
            if let (Ok(min), Ok(hour)) = (parts[0].parse::<u8>(), parts[1].parse::<u8>()) {
                if hour <= 23 && min <= 59 {
                    return Some(format!("{hour:02}:{min:02}"));
                }
            }
        }
    }
    None
}

struct BackupScheduleFiles {
    systemd_service: String,
    systemd_timer: String,
    cron: String,
    crontab_block: Vec<String>,
}

fn backup_schedule_files_of(
    folder: &str,
    bash: &str,
    path_value: &str,
    docker_settings: &[(String, String)],
    home: &str,
    user: &str,
    time: &TimeOfDay,
) -> BackupScheduleFiles {
    let script = Path::new(folder).join("backup.sh").display().to_string();
    let written_for = format!(
        "# Written by npm start for {folder}, from BACKUP_SCHEDULE and BACKUP_AT in its config.env."
    );
    let rewritten = "# npm start writes it again: change those settings, and run npm start.";
    let mut environment = vec![("PATH".to_string(), path_value.to_string())];
    environment.extend(docker_settings.iter().cloned());

    let mut cron_parts: Vec<String> = environment
        .iter()
        .map(|(k, v)| format!("{k}={}", shell_word(v)))
        .collect();
    cron_parts.push(shell_word(bash));
    cron_parts.push(shell_word(&script));
    cron_parts.push("--scheduled".to_string());
    let cron_command = cron_parts.join(" ").replace('%', "'\\%'");
    let when = format!("{} {} * * *", time.minute, time.hour);

    let mut systemd_env = environment;
    systemd_env.push(("HOME".to_string(), home.to_string()));
    let env_line = systemd_env
        .iter()
        .map(|(k, v)| systemd_word(&format!("{k}={v}")))
        .collect::<Vec<_>>()
        .join(" ");

    let systemd_service = [
        written_for.as_str(),
        rewritten,
        "[Unit]",
        &format!("Description=OneUptime backup (npm run backup) of {folder}"),
        "After=docker.service",
        "",
        "[Service]",
        "Type=oneshot",
        &format!("Environment={env_line}"),
        &format!(
            "ExecStart={} {} --scheduled",
            systemd_word(bash),
            systemd_word(&script)
        ),
        "",
    ]
    .join("\n");

    let systemd_timer = [
        written_for.as_str(),
        rewritten,
        "[Unit]",
        &format!(
            "Description=Back up OneUptime ({folder}) every day at {}",
            time.text
        ),
        "",
        "[Timer]",
        &format!("OnCalendar=*-*-* {}:00", time.text),
        "Persistent=true",
        "",
        "[Install]",
        "WantedBy=timers.target",
        "",
    ]
    .join("\n");

    let cron = [
        written_for.as_str(),
        rewritten,
        &format!("{when} {user} {cron_command}"),
        "",
    ]
    .join("\n");

    let crontab_block = vec![
        format!(
            "# BEGIN OneUptime backup of {folder} (npm start writes this from BACKUP_SCHEDULE and BACKUP_AT in config.env)"
        ),
        format!("{when} {cron_command}"),
        format!("# END OneUptime backup of {folder}"),
    ];

    BackupScheduleFiles {
        systemd_service,
        systemd_timer,
        cron,
        crontab_block,
    }
}

#[derive(Debug, Clone)]
enum SchedulePlaceKind {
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
struct SchedulePlace {
    label: String,
    kind: SchedulePlaceKind,
}

impl SchedulePlace {
    fn is_systemd(&self) -> bool {
        matches!(self.kind, SchedulePlaceKind::Systemd { .. })
    }

    fn is_cron(&self) -> bool {
        matches!(self.kind, SchedulePlaceKind::Cron { .. })
    }

    fn can_write(&self, effects: &dyn ScheduleEffects) -> bool {
        match &self.kind {
            SchedulePlaceKind::Crontab { error, .. } => error.is_none(),
            _ => effects.is_root(),
        }
    }

    fn written_folder(&self) -> Option<&str> {
        match &self.kind {
            SchedulePlaceKind::Systemd { written_folder, .. }
            | SchedulePlaceKind::Cron { written_folder, .. } => written_folder.as_deref(),
            SchedulePlaceKind::Crontab { .. } => None,
        }
    }

    fn text(&self) -> String {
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

fn backup_folder_of(folder: &Path, settings: &Settings, effects: &dyn ScheduleEffects) -> PathBuf {
    let dir = settings.trimmed("DATABASE_BACKUP_DIRECTORY");
    let dir = if dir.is_empty() { "./Backups" } else { &dir };
    if dir == "/Backups" && !effects.exists(Path::new("/Backups")) {
        return folder.join("Backups");
    }
    let p = Path::new(dir);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        folder.join(p)
    }
}

/// Checks (and with `apply`, installs/updates/removes) the daily `backup.sh`
/// schedule on Linux (`BackupSchedule.js::scheduleBackups`).
pub fn schedule_backups(
    folder: &Path,
    settings: &Settings,
    env: &HashMap<String, String>,
    apply: bool,
    are_scheduled_backups_on: Option<bool>,
    effects: &dyn ScheduleEffects,
) -> BackupScheduleOutcome {
    let resolved = fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
    let folder_str = resolved.display().to_string();
    let mut outcome = BackupScheduleOutcome::default();

    if !effects.exists(&resolved.join("backup.sh")) {
        return outcome;
    }

    let (mode, wanted_time, problems) = backup_schedule_settings_of(settings);
    for (msg, fix) in problems {
        outcome
            .findings
            .push(Finding::warn("backup-schedule-setting-invalid", msg, fix));
    }
    if mode == BackupScheduleMode::Invalid {
        return outcome;
    }
    if effects.platform() != "linux" {
        outcome.findings.push(Finding::note(
            "backup-schedule-not-linux",
            "npm start schedules backups on Linux only: on this server, run npm run backup every day yourself.",
        ));
        return outcome;
    }

    let path_env = env.get("PATH").map(String::as_str).unwrap_or_default();
    let has_crontab = effects.which("crontab", path_env).is_some();

    let mut places: Vec<SchedulePlace> = Vec::new();
    let svc = effects.read(&Path::new(SYSTEMD_DIRECTORY).join(BACKUP_SYSTEMD_SERVICE));
    let tmr = effects.read(&Path::new(SYSTEMD_DIRECTORY).join(BACKUP_SYSTEMD_TIMER));
    if svc.is_some() || tmr.is_some() {
        let written_folder = tmr
            .as_deref()
            .and_then(backup_written_for_of)
            .or_else(|| svc.as_deref().and_then(backup_written_for_of));
        places.push(SchedulePlace {
            label: format!("systemd timer {BACKUP_SYSTEMD_TIMER}"),
            kind: SchedulePlaceKind::Systemd {
                service: svc,
                timer: tmr,
                written_folder,
            },
        });
    }
    if let Some(cron_text) = effects.read(Path::new(BACKUP_CRON_FILE)) {
        let written_folder = backup_written_for_of(&cron_text);
        places.push(SchedulePlace {
            label: BACKUP_CRON_FILE.to_string(),
            kind: SchedulePlaceKind::Cron {
                text: cron_text,
                written_folder,
            },
        });
    }
    let mut crontab_users: Vec<Option<String>> = vec![None];
    let sudo_user = effects.sudo_user().trim();
    if effects.is_root() && !sudo_user.is_empty() && sudo_user != "root" {
        crontab_users.push(Some(sudo_user.to_string()));
    }
    if has_crontab {
        for user in crontab_users {
            let label = format!(
                "the crontab of {}",
                user.as_deref().unwrap_or_else(|| effects.user())
            );
            match read_crontab(effects, user.as_deref()) {
                Ok(text) => {
                    let lines: Vec<String> = text
                        .strip_suffix('\n')
                        .unwrap_or(&text)
                        .split('\n')
                        .map(str::to_string)
                        .collect();
                    let block = backup_crontab_block_of(&lines, &folder_str)
                        .map(|(b, e)| lines[b..=e].to_vec());
                    places.push(SchedulePlace {
                        label,
                        kind: SchedulePlaceKind::Crontab {
                            user,
                            text: Some(text),
                            error: None,
                            block,
                        },
                    });
                }
                Err(error) => {
                    places.push(SchedulePlace {
                        label,
                        kind: SchedulePlaceKind::Crontab {
                            user,
                            text: None,
                            error: Some(error),
                            block: None,
                        },
                    });
                }
            }
        }
    }

    let is_ours = |place: &SchedulePlace| -> bool {
        match &place.kind {
            SchedulePlaceKind::Crontab { block, .. } => block.is_some(),
            SchedulePlaceKind::Systemd { written_folder, .. }
            | SchedulePlaceKind::Cron { written_folder, .. } => match written_folder {
                None => false,
                Some(wf) => wf == &folder_str || !effects.exists(&Path::new(wf).join("backup.sh")),
            },
        }
    };
    let ours: Vec<&SchedulePlace> = places.iter().filter(|p| is_ours(p)).collect();

    // Detect operator-owned cron job or systemd unit.
    let mut own_where: Option<String> = None;
    for place in &places {
        if let SchedulePlaceKind::Crontab { text: Some(t), .. } = &place.kind {
            if own_cron_job_of(t, &folder_str, effects.home()).is_some() {
                own_where = Some(place.label.clone());
                break;
            }
        }
    }
    if own_where.is_none() {
        if let Some(etc_crontab) = effects.read(Path::new("/etc/crontab")) {
            if own_cron_job_of(&etc_crontab, &folder_str, effects.home()).is_some() {
                own_where = Some("/etc/crontab".to_string());
            }
        }
    }
    if own_where.is_none() {
        for name in effects.list(Path::new(CRON_DIRECTORY)) {
            let p = Path::new(CRON_DIRECTORY).join(&name);
            if let Some(text) = effects.read(&p) {
                if name == BACKUP_SCHEDULE_NAME && backup_written_for_of(&text).is_some() {
                    continue;
                }
                if own_cron_job_of(&text, &folder_str, effects.home()).is_some() {
                    own_where = Some(p.display().to_string());
                    break;
                }
            }
        }
    }
    if own_where.is_none() && effects.is_root() {
        'spool: for spool in ["/var/spool/cron/crontabs", "/var/spool/cron"] {
            for name in effects.list(Path::new(spool)) {
                if let Some(text) = effects.read(&Path::new(spool).join(&name)) {
                    if own_cron_job_of(&text, &folder_str, effects.home()).is_some() {
                        own_where = Some(format!("the crontab of {name}"));
                        break 'spool;
                    }
                }
            }
        }
    }
    if own_where.is_none() {
        for place in &places {
            if let SchedulePlaceKind::Systemd {
                written_folder: None,
                ..
            } = &place.kind
            {
                let units = place.text();
                if units.contains(&folder_str) && mentions_backup_command(&units) {
                    own_where = Some(place.label.clone());
                    break;
                }
            }
        }
    }

    let begin_line = format!(
        "# BEGIN OneUptime backup of {folder_str} (npm start writes this from BACKUP_SCHEDULE and BACKUP_AT in config.env)"
    );
    let end_line = format!("# END OneUptime backup of {folder_str}");

    let remove_place = |place: &SchedulePlace| -> Option<String> {
        match &place.kind {
            SchedulePlaceKind::Systemd { .. } => {
                effects.run(
                    "systemctl",
                    &["disable", "--now", BACKUP_SYSTEMD_TIMER],
                    None,
                );
                for name in [BACKUP_SYSTEMD_TIMER, BACKUP_SYSTEMD_SERVICE] {
                    let p = Path::new(SYSTEMD_DIRECTORY).join(name);
                    if effects.exists(&p) {
                        if let Err(err) = effects.remove(&p) {
                            return Some(format!(
                                "{SYSTEMD_DIRECTORY} could not be written ({err})"
                            ));
                        }
                    }
                }
                effects.run("systemctl", &["daemon-reload"], None);
                None
            }
            SchedulePlaceKind::Cron { .. } => effects
                .remove(Path::new(BACKUP_CRON_FILE))
                .err()
                .map(|err| format!("{BACKUP_CRON_FILE} could not be removed ({err})")),
            SchedulePlaceKind::Crontab { user, text, .. } => {
                let updated = crontab_without_block(
                    text.as_deref().unwrap_or_default(),
                    &begin_line,
                    &end_line,
                );
                let res = write_crontab(effects, user.as_deref(), &updated);
                (!res.succeeded()).then(|| format!("crontab said: {}", said_by(&res)))
            }
        }
    };

    let none_reason = if mode == BackupScheduleMode::Off {
        Some((
            "Backups: npm run backup is no longer scheduled: BACKUP_SCHEDULE=off in config.env."
                .to_string(),
            "npm run backup is scheduled ({where}), although BACKUP_SCHEDULE=off in config.env."
                .to_string(),
            Finding::note(
                "backup-schedule-off",
                "npm run backup is not scheduled: BACKUP_SCHEDULE=off in config.env. Back this server up some other way.",
            ),
        ))
    } else if are_scheduled_backups_on == Some(true) {
        Some((
            "Backups: the Enterprise Edition's scheduled backups are on, so npm run backup is no longer scheduled as well."
                .to_string(),
            "npm run backup is scheduled ({where}), and the Enterprise Edition's scheduled backups are on too, so the server is backed up twice."
                .to_string(),
            Finding::ok(
                "backup-schedule-enterprise",
                "The Enterprise Edition's scheduled backups are on, so npm run backup is not scheduled as well.",
            ),
        ))
    } else {
        own_where.as_ref().map(|where_str| {
            (
                format!(
                    "Backups: a cron job of your own runs npm run backup (in {where_str}), so npm start's schedule of it was removed."
                ),
                format!(
                    "npm run backup is scheduled ({{where}}), and a cron job of your own runs it too (in {where_str}), so the server is backed up twice."
                ),
                Finding::ok(
                    "backup-schedule-own-cron",
                    format!(
                        "A cron job of your own backs this server up (in {where_str}), so npm start schedules none."
                    ),
                ),
            )
        })
    };

    if let Some((removed_msg, kept_tpl, ok_finding)) = none_reason {
        let mut is_left = false;
        for place in ours {
            if apply && place.can_write(effects) && remove_place(place).is_none() {
                outcome.lines.push(changed_line(&removed_msg));
                continue;
            }
            is_left = true;
            outcome.findings.push(Finding::warn(
                "backup-schedule-left-over",
                kept_tpl.replace("{where}", &place.label),
                if place.can_write(effects) {
                    "Run npm run doctor -- --fix, or npm start, to remove it."
                } else {
                    "Run sudo npm run doctor -- --fix to remove it."
                },
            ));
        }
        if !is_left {
            outcome.findings.push(ok_finding);
        }
        return outcome;
    }

    // Daily schedule.
    if !is_schedulable_folder(&folder_str) {
        outcome.findings.push(Finding::warn(
            "backup-schedule-folder-unsupported",
            format!("npm run backup cannot be scheduled for {folder_str}: a schedule cannot hold some of the characters in its path."),
            "Move OneUptime to a folder whose path has only letters, digits, spaces and . _ - /, or run npm run backup every day yourself.",
        ));
        return outcome;
    }

    let docker = effects.which("docker", path_env);
    let bash = effects
        .which("bash", path_env)
        .unwrap_or_else(|| "/bin/bash".to_string());
    let docker_settings: Vec<(String, String)> = DOCKER_SETTINGS
        .iter()
        .filter_map(|name| {
            let val = env.get(*name)?.trim();
            is_schedulable_value(val).then(|| ((*name).to_string(), val.to_string()))
        })
        .collect();
    let files = backup_schedule_files_of(
        &folder_str,
        &bash,
        &schedule_path_of(effects.exec_path(), docker.as_deref()),
        &docker_settings,
        effects.home(),
        effects.user(),
        &wanted_time,
    );
    let runs_at = format!("every day at {}, this server's time", wanted_time.text);
    let backup_log = backup_folder_of(&resolved, settings, effects)
        .join("backup.log")
        .display()
        .to_string();

    let write_place = |place: &SchedulePlace| -> Option<String> {
        match &place.kind {
            SchedulePlaceKind::Systemd { .. } => {
                if let Err(err) = effects.write(
                    &Path::new(SYSTEMD_DIRECTORY).join(BACKUP_SYSTEMD_SERVICE),
                    &files.systemd_service,
                ) {
                    return Some(format!("{SYSTEMD_DIRECTORY} could not be written ({err})"));
                }
                if let Err(err) = effects.write(
                    &Path::new(SYSTEMD_DIRECTORY).join(BACKUP_SYSTEMD_TIMER),
                    &files.systemd_timer,
                ) {
                    return Some(format!("{SYSTEMD_DIRECTORY} could not be written ({err})"));
                }
                for args in [
                    &["daemon-reload"][..],
                    &["enable", BACKUP_SYSTEMD_TIMER][..],
                    &["restart", BACKUP_SYSTEMD_TIMER][..],
                ] {
                    let res = effects.run("systemctl", args, None);
                    if !res.succeeded() {
                        return Some(format!(
                            "systemctl {} said: {}",
                            args.join(" "),
                            said_by(&res)
                        ));
                    }
                }
                None
            }
            SchedulePlaceKind::Cron { .. } => effects
                .write(Path::new(BACKUP_CRON_FILE), &files.cron)
                .err()
                .map(|err| format!("{BACKUP_CRON_FILE} could not be written ({err})")),
            SchedulePlaceKind::Crontab { user, text, .. } => {
                let updated = crontab_with_block(
                    text.as_deref().unwrap_or_default(),
                    &begin_line,
                    &end_line,
                    &files.crontab_block,
                );
                let res = write_crontab(effects, user.as_deref(), &updated);
                (!res.succeeded()).then(|| format!("crontab said: {}", said_by(&res)))
            }
        }
    };

    let chosen: SchedulePlace = if let Some(existing) = ours.first().copied() {
        let up_to_date = match &existing.kind {
            SchedulePlaceKind::Systemd { service, timer, .. } => {
                service.as_deref() == Some(files.systemd_service.as_str())
                    && timer.as_deref() == Some(files.systemd_timer.as_str())
            }
            SchedulePlaceKind::Cron { text, .. } => text == &files.cron,
            SchedulePlaceKind::Crontab { block, .. } => {
                block.as_ref().is_some_and(|b| b == &files.crontab_block)
            }
        };
        if !up_to_date {
            let text = existing.text();
            let scheduled_at = scheduled_time_of(&text);
            let path_val = scheduled_path_of(&text);
            let missing_bins: Vec<&str> = ["docker", "node"]
                .into_iter()
                .filter(|name| {
                    path_val.as_deref().is_some_and(|pv| {
                        !pv.split(':').any(|dir| {
                            !dir.is_empty() && effects.exists(&Path::new(dir).join(name))
                        })
                    })
                })
                .collect();
            let ood_why = if let Some(wf) = existing.written_folder().filter(|wf| *wf != folder_str)
            {
                Some(format!("it backs up {wf}, which is gone"))
            } else if scheduled_at.as_deref() != Some(wanted_time.text.as_str()) {
                Some(match scheduled_at {
                    Some(at) => format!("it runs at {at}, and BACKUP_AT is {}", wanted_time.text),
                    None => "an older npm start wrote it".to_string(),
                })
            } else if !missing_bins.is_empty() {
                Some(format!(
                    "the PATH it runs with finds no {}",
                    missing_bins.join(" and no ")
                ))
            } else if path_val.is_none()
                || !text.contains(&resolved.join("backup.sh").display().to_string())
                || !text.contains("--scheduled")
            {
                Some("an older npm start wrote it".to_string())
            } else {
                None
            };

            if apply && existing.can_write(effects) {
                if let Some(problem) = write_place(existing) {
                    outcome.findings.push(Finding::warn(
                        "backup-schedule-failed",
                        format!(
                            "The schedule of npm run backup ({}) could not be brought up to date: {problem}.",
                            existing.label
                        ),
                        "Run npm run doctor -- --fix to try again.",
                    ));
                    return outcome;
                }
                let why = ood_why.unwrap_or_else(|| {
                    "node or docker has moved since npm start wrote it".to_string()
                });
                outcome.lines.push(changed_line(&format!(
                    "Backups: npm run backup now runs {runs_at} ({}): {why}.",
                    existing.label
                )));
            } else if let Some(why) = ood_why {
                outcome.findings.push(Finding::warn(
                    "backup-schedule-out-of-date",
                    format!(
                        "The schedule of npm run backup ({}) is out of date: {why}.",
                        existing.label
                    ),
                    if existing.can_write(effects) {
                        "Run npm run doctor -- --fix, or npm start."
                    } else {
                        "Run sudo npm run doctor -- --fix."
                    },
                ));
                return outcome;
            }
        }
        existing.clone()
    } else {
        let has_systemd = effects.exists(Path::new("/run/systemd/system"));
        let free_systemd = !places.iter().any(SchedulePlace::is_systemd);
        let free_cron = !places.iter().any(SchedulePlace::is_cron);
        let own_crontab = places
            .iter()
            .find(|p| matches!(&p.kind, SchedulePlaceKind::Crontab { user: None, .. }));
        let candidate = if effects.is_root() && has_systemd && free_systemd {
            Some(SchedulePlace {
                label: format!("systemd timer {BACKUP_SYSTEMD_TIMER}"),
                kind: SchedulePlaceKind::Systemd {
                    service: None,
                    timer: None,
                    written_folder: Some(folder_str.clone()),
                },
            })
        } else if effects.is_root() && effects.exists(Path::new(CRON_DIRECTORY)) && free_cron {
            Some(SchedulePlace {
                label: BACKUP_CRON_FILE.to_string(),
                kind: SchedulePlaceKind::Cron {
                    text: String::new(),
                    written_folder: Some(folder_str.clone()),
                },
            })
        } else {
            own_crontab.filter(|p| p.can_write(effects)).cloned()
        };

        let Some(place) = candidate else {
            let crontab_err = own_crontab.and_then(|p| match &p.kind {
                SchedulePlaceKind::Crontab { error, .. } => error.as_deref(),
                _ => None,
            });
            outcome.findings.push(Finding::warn(
                "backup-not-scheduled",
                match crontab_err {
                    Some(err) => format!("Nothing runs npm run backup on this server, and npm start could not schedule it: crontab -l said {err}."),
                    None => "Nothing runs npm run backup on this server, and npm start cannot schedule it: there is no systemd it may use (as root) and no cron.".to_string(),
                },
                "Install cron (or run npm start as root), or run npm run backup every day from a scheduler of your own; BACKUP_SCHEDULE=off in config.env says you back it up another way.",
            ));
            return outcome;
        };

        if !apply {
            outcome.findings.push(Finding::warn(
                "backup-not-scheduled",
                "Nothing runs npm run backup on this server, so it is not backed up.",
                format!("Run npm run doctor -- --fix (or npm start) to run it {runs_at}. Set BACKUP_SCHEDULE=off in config.env if you back it up another way."),
            ));
            return outcome;
        }
        if let Some(problem) = write_place(&place) {
            outcome.findings.push(Finding::warn(
                "backup-schedule-failed",
                format!("npm run backup could not be scheduled ({}): {problem}.", place.label),
                "Run npm run doctor -- --fix to try again, or run npm run backup every day yourself.",
            ));
            return outcome;
        }
        outcome.lines.push(changed_line(&format!(
            "Backups: npm run backup now runs {runs_at} ({}), and writes what it did to {backup_log}. BACKUP_SCHEDULE=off in config.env turns it off.",
            place.label
        )));
        place
    };

    for extra in ours.iter().skip(1).copied() {
        if apply && extra.can_write(effects) && remove_place(extra).is_none() {
            outcome.lines.push(changed_line(&format!(
                "Backups: npm run backup was scheduled twice; the one in {} was removed.",
                extra.label
            )));
        } else {
            outcome.findings.push(Finding::warn(
                "backup-schedule-twice",
                format!(
                    "npm run backup is scheduled twice: in {} and in {}.",
                    chosen.label, extra.label
                ),
                if extra.can_write(effects) {
                    "Run npm run doctor -- --fix to keep one."
                } else {
                    "Run sudo npm run doctor -- --fix to keep one."
                },
            ));
        }
    }

    if apply && chosen.is_systemd() && chosen.can_write(effects) {
        let enabled = effects.run("systemctl", &["is-enabled", BACKUP_SYSTEMD_TIMER], None);
        let active = effects.run("systemctl", &["is-active", BACKUP_SYSTEMD_TIMER], None);
        if enabled.error.is_none()
            && active.error.is_none()
            && (enabled.stdout.trim() != "enabled" || active.stdout.trim() != "active")
            && effects
                .run(
                    "systemctl",
                    &["enable", "--now", BACKUP_SYSTEMD_TIMER],
                    None,
                )
                .succeeded()
        {
            outcome.lines.push(changed_line(&format!(
                "Backups: the {} was off, and is on again: npm run backup runs {runs_at}.",
                chosen.label
            )));
        }
    }

    if chosen.is_systemd() {
        let enabled = effects.run("systemctl", &["is-enabled", BACKUP_SYSTEMD_TIMER], None);
        let active = effects.run("systemctl", &["is-active", BACKUP_SYSTEMD_TIMER], None);
        if enabled.error.is_some() || active.error.is_some() {
            let failed = if enabled.error.is_some() {
                &enabled
            } else {
                &active
            };
            outcome.findings.push(Finding::warn(
                "backup-schedule-not-running",
                format!(
                    "Whether the {} runs could not be checked: systemctl {}.",
                    chosen.label,
                    said_by(failed)
                ),
                format!("Run systemctl status {BACKUP_SYSTEMD_TIMER} to see it."),
            ));
        } else if enabled.stdout.trim() != "enabled" || active.stdout.trim() != "active" {
            let e_str = {
                let s = enabled.stdout.trim();
                if s.is_empty() {
                    "not enabled"
                } else {
                    s
                }
            };
            let a_str = {
                let s = active.stdout.trim();
                if s.is_empty() {
                    "not active"
                } else {
                    s
                }
            };
            outcome.findings.push(Finding::warn(
                "backup-schedule-not-running",
                format!(
                    "The {} is not running ({e_str}, {a_str}), so npm run backup does not run.",
                    chosen.label
                ),
                format!("Run sudo npm run doctor -- --fix, or sudo systemctl enable --now {BACKUP_SYSTEMD_TIMER}."),
            ));
        } else {
            outcome.findings.push(Finding::ok(
                "backup-scheduled",
                format!("npm run backup runs {runs_at} ({}).", chosen.label),
            ));
        }
    } else if effects.is_cron_running() == Some(false) {
        let subject = if chosen.is_cron() {
            chosen.label.clone()
        } else {
            format!("The schedule in {}", chosen.label)
        };
        outcome.findings.push(Finding::warn(
            "backup-schedule-not-running",
            format!("{subject} runs npm run backup, but cron does not run on this server, so it never does."),
            "Start cron (sudo service cron start, or crond), and have it start with the server.",
        ));
    } else {
        outcome.findings.push(Finding::ok(
            "backup-scheduled",
            format!("npm run backup runs {runs_at} ({}).", chosen.label),
        ));
    }

    outcome
}

// ============================================================================
// 4. DoctorSchedule.js
// ============================================================================

/// Mode reported by [`schedule_doctor`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DoctorScheduleMode {
    Scheduled,
    Off,
}

/// Result of [`schedule_doctor`].
#[derive(Debug, Clone, Default)]
pub struct DoctorScheduleOutcome {
    pub lines: Vec<String>,
    pub findings: Vec<Finding>,
    pub mode: Option<DoctorScheduleMode>,
}

fn every_words_of(minutes: u32) -> String {
    if minutes == 60 {
        "every hour".to_string()
    } else {
        format!("every {minutes} minutes")
    }
}

/// Parsed `DOCTOR_SCHEDULE` setting (`DoctorSchedule.js::scheduleSettingOf`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorScheduleSetting {
    pub mode: Option<DoctorScheduleMode>,
    pub every: Option<(String, u32)>,
    pub problems: Vec<(String, String)>,
}

/// Parses `DOCTOR_SCHEDULE` (`DoctorSchedule.js::scheduleSettingOf`).
pub fn doctor_schedule_setting_of(settings: &Settings) -> DoctorScheduleSetting {
    let raw = settings.trimmed("DOCTOR_SCHEDULE");
    if raw.eq_ignore_ascii_case("off") {
        return DoctorScheduleSetting {
            mode: Some(DoctorScheduleMode::Off),
            every: None,
            problems: Vec::new(),
        };
    }
    let every = if raw.is_empty() {
        DEFAULT_DOCTOR_SCHEDULE.to_string()
    } else {
        raw.to_ascii_lowercase()
    };
    match every_minutes_of(&every) {
        Some(minutes) => DoctorScheduleSetting {
            mode: Some(DoctorScheduleMode::Scheduled),
            every: Some((every, minutes)),
            problems: Vec::new(),
        },
        None => DoctorScheduleSetting {
            mode: None,
            every: None,
            problems: vec![(
                format!(
                    "DOCTOR_SCHEDULE is \"{}\" in config.env, which is no schedule the doctor runs on, so npm start left its schedule as it was.",
                    shown_short(&raw, 40)
                ),
                "Set DOCTOR_SCHEDULE to 5m, 10m, 15m, 30m or 1h (or off) in config.env, and run npm start."
                    .to_string(),
            )],
        },
    }
}

fn doctor_written_for_of(text: &str) -> Option<String> {
    let first = text.split('\n').next()?;
    let rest = first.strip_prefix("# Written by npm start for ")?;
    let folder = rest.strip_suffix(", from DOCTOR_SCHEDULE in its config.env.")?;
    (!folder.is_empty()).then(|| folder.to_string())
}

fn doctor_crontab_block_of(lines: &[String], folder: &str) -> Option<(usize, usize)> {
    let begin_line = format!(
        "# BEGIN OneUptime doctor of {folder} (npm start writes this from DOCTOR_SCHEDULE in config.env)"
    );
    let end_line = format!("# END OneUptime doctor of {folder}");
    let begin = lines.iter().position(|l| l == &begin_line)?;
    let end = lines[begin..].iter().position(|l| l == &end_line)?;
    Some((begin, begin + end))
}

/// Extracts `--every <interval>` in minutes from a doctor schedule (`scheduledEveryOf`).
pub fn scheduled_every_of(text: &str) -> Option<u32> {
    for line in text.split('\n') {
        let mut rest = line;
        while let Some(pos) = rest.find("--every ") {
            rest = &rest[pos + "--every ".len()..];
            let token = rest
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .trim_matches('\'');
            if let Some(mins) = every_minutes_of(token) {
                return Some(mins);
            }
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn doctor_schedule_files_of(
    folder: &str,
    node: &str,
    path_value: &str,
    docker_settings: &[(String, String)],
    home: &str,
    user: &str,
    every: &str,
    every_minutes: u32,
) -> BackupScheduleFiles {
    let written_for =
        format!("# Written by npm start for {folder}, from DOCTOR_SCHEDULE in its config.env.");
    let rewritten = "# npm start writes it again: change that setting, and run npm start.";
    let mut environment = vec![("PATH".to_string(), path_value.to_string())];
    environment.extend(docker_settings.iter().cloned());
    let script = Path::new(folder)
        .join(DOCTOR_SCRIPT_REL)
        .display()
        .to_string();
    let command = [
        node.to_string(),
        script,
        "--report".to_string(),
        "--every".to_string(),
        every.to_string(),
        "--quiet".to_string(),
    ];
    let mut cron_parts = vec!["cd".to_string(), shell_word(folder), "&&".to_string()];
    for (k, v) in &environment {
        cron_parts.push(format!("{k}={}", shell_word(v)));
    }
    for part in &command {
        cron_parts.push(shell_word(part));
    }
    cron_parts.push(">/dev/null".to_string());
    cron_parts.push("2>&1".to_string());
    let cron_command = cron_parts.join(" ").replace('%', "'\\%'");
    let when = if every_minutes == 60 {
        "0 * * * *".to_string()
    } else {
        format!("*/{every_minutes} * * * *")
    };

    let mut systemd_env = environment;
    systemd_env.push(("HOME".to_string(), home.to_string()));
    let env_line = systemd_env
        .iter()
        .map(|(k, v)| systemd_word(&format!("{k}={v}")))
        .collect::<Vec<_>>()
        .join(" ");
    let exec_start = command
        .iter()
        .map(|c| systemd_word(c))
        .collect::<Vec<_>>()
        .join(" ");
    let on_calendar = if every_minutes == 60 {
        "hourly".to_string()
    } else {
        format!("*:0/{every_minutes}")
    };

    let systemd_service = [
        written_for.as_str(),
        rewritten,
        "[Unit]",
        &format!("Description=OneUptime doctor (npm run doctor -- --report) of {folder}"),
        "After=docker.service",
        "",
        "[Service]",
        "Type=oneshot",
        &format!("WorkingDirectory={folder}"),
        &format!("Environment={env_line}"),
        &format!("ExecStart={exec_start}"),
        "SuccessExitStatus=1",
        "",
    ]
    .join("\n");

    let systemd_timer = [
        written_for.as_str(),
        rewritten,
        "[Unit]",
        &format!(
            "Description=Check OneUptime ({folder}) {}, and tell OneUptime Health",
            every_words_of(every_minutes)
        ),
        "",
        "[Timer]",
        &format!("OnCalendar={on_calendar}"),
        "",
        "[Install]",
        "WantedBy=timers.target",
        "",
    ]
    .join("\n");

    let cron = [
        written_for.as_str(),
        rewritten,
        &format!("{when} {user} {cron_command}"),
        "",
    ]
    .join("\n");

    let crontab_block = vec![
        format!(
            "# BEGIN OneUptime doctor of {folder} (npm start writes this from DOCTOR_SCHEDULE in config.env)"
        ),
        format!("{when} {cron_command}"),
        format!("# END OneUptime doctor of {folder}"),
    ];

    BackupScheduleFiles {
        systemd_service,
        systemd_timer,
        cron,
        crontab_block,
    }
}

/// Checks (and with `apply`, installs/updates/removes) the scheduled doctor
/// timer/cron job on Linux (`DoctorSchedule.js::scheduleDoctor`).
pub fn schedule_doctor(
    folder: &Path,
    settings: &Settings,
    env: &HashMap<String, String>,
    apply: bool,
    effects: &dyn ScheduleEffects,
) -> DoctorScheduleOutcome {
    let resolved = fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
    let folder_str = resolved.display().to_string();
    let mut outcome = DoctorScheduleOutcome::default();

    if !effects.exists(&resolved.join(DOCTOR_SCRIPT_REL))
        || !effects.exists(&resolved.join(COMPOSE_FILE_NAME))
    {
        return outcome;
    }

    let DoctorScheduleSetting {
        mode,
        every: every_opt,
        problems,
    } = doctor_schedule_setting_of(settings);
    for (msg, fix) in problems {
        outcome
            .findings
            .push(Finding::warn("doctor-schedule-setting-invalid", msg, fix));
    }
    let Some(mode) = mode else {
        return outcome;
    };
    outcome.mode = Some(mode);

    if effects.platform() != "linux" {
        if mode == DoctorScheduleMode::Scheduled {
            outcome.findings.push(Finding::note(
                "doctor-schedule-not-linux",
                "npm start schedules the doctor on Linux only: on this server, run npm run doctor -- --report from a scheduler of your own, so OneUptime Health hears what the server sees.",
            ));
        }
        return outcome;
    }

    let path_env = env.get("PATH").map(String::as_str).unwrap_or_default();
    let has_crontab = effects.which("crontab", path_env).is_some();

    let mut places: Vec<SchedulePlace> = Vec::new();
    let svc = effects.read(&Path::new(SYSTEMD_DIRECTORY).join(DOCTOR_SYSTEMD_SERVICE));
    let tmr = effects.read(&Path::new(SYSTEMD_DIRECTORY).join(DOCTOR_SYSTEMD_TIMER));
    if svc.is_some() || tmr.is_some() {
        let written_folder = tmr
            .as_deref()
            .and_then(doctor_written_for_of)
            .or_else(|| svc.as_deref().and_then(doctor_written_for_of));
        places.push(SchedulePlace {
            label: format!("systemd timer {DOCTOR_SYSTEMD_TIMER}"),
            kind: SchedulePlaceKind::Systemd {
                service: svc,
                timer: tmr,
                written_folder,
            },
        });
    }
    if let Some(cron_text) = effects.read(Path::new(DOCTOR_CRON_FILE)) {
        let written_folder = doctor_written_for_of(&cron_text);
        places.push(SchedulePlace {
            label: DOCTOR_CRON_FILE.to_string(),
            kind: SchedulePlaceKind::Cron {
                text: cron_text,
                written_folder,
            },
        });
    }
    if has_crontab {
        let label = format!("the crontab of {}", effects.user());
        match read_crontab(effects, None) {
            Ok(text) => {
                let lines: Vec<String> = text
                    .strip_suffix('\n')
                    .unwrap_or(&text)
                    .split('\n')
                    .map(str::to_string)
                    .collect();
                let block = doctor_crontab_block_of(&lines, &folder_str)
                    .map(|(b, e)| lines[b..=e].to_vec());
                places.push(SchedulePlace {
                    label,
                    kind: SchedulePlaceKind::Crontab {
                        user: None,
                        text: Some(text),
                        error: None,
                        block,
                    },
                });
            }
            Err(error) => {
                places.push(SchedulePlace {
                    label,
                    kind: SchedulePlaceKind::Crontab {
                        user: None,
                        text: None,
                        error: Some(error),
                        block: None,
                    },
                });
            }
        }
    }

    let is_ours = |place: &SchedulePlace| -> bool {
        match &place.kind {
            SchedulePlaceKind::Crontab { block, .. } => block.is_some(),
            SchedulePlaceKind::Systemd { written_folder, .. }
            | SchedulePlaceKind::Cron { written_folder, .. } => match written_folder {
                None => false,
                Some(wf) => {
                    wf == &folder_str || !effects.exists(&Path::new(wf).join(DOCTOR_SCRIPT_REL))
                }
            },
        }
    };
    let ours: Vec<&SchedulePlace> = places.iter().filter(|p| is_ours(p)).collect();

    let begin_line = format!(
        "# BEGIN OneUptime doctor of {folder_str} (npm start writes this from DOCTOR_SCHEDULE in config.env)"
    );
    let end_line = format!("# END OneUptime doctor of {folder_str}");

    let remove_place = |place: &SchedulePlace| -> Option<String> {
        match &place.kind {
            SchedulePlaceKind::Systemd { .. } => {
                effects.run(
                    "systemctl",
                    &["disable", "--now", DOCTOR_SYSTEMD_TIMER],
                    None,
                );
                for name in [DOCTOR_SYSTEMD_TIMER, DOCTOR_SYSTEMD_SERVICE] {
                    let p = Path::new(SYSTEMD_DIRECTORY).join(name);
                    if effects.exists(&p) {
                        if let Err(err) = effects.remove(&p) {
                            return Some(format!(
                                "{SYSTEMD_DIRECTORY} could not be written ({err})"
                            ));
                        }
                    }
                }
                effects.run("systemctl", &["daemon-reload"], None);
                None
            }
            SchedulePlaceKind::Cron { .. } => effects
                .remove(Path::new(DOCTOR_CRON_FILE))
                .err()
                .map(|err| format!("{DOCTOR_CRON_FILE} could not be removed ({err})")),
            SchedulePlaceKind::Crontab { user, text, .. } => {
                let updated = crontab_without_block(
                    text.as_deref().unwrap_or_default(),
                    &begin_line,
                    &end_line,
                );
                let res = write_crontab(effects, user.as_deref(), &updated);
                (!res.succeeded()).then(|| format!("crontab said: {}", said_by(&res)))
            }
        }
    };

    if mode == DoctorScheduleMode::Off {
        let mut is_left = false;
        for place in ours {
            if apply && place.can_write(effects) && remove_place(place).is_none() {
                outcome.lines.push(changed_line(
                    "Checks: npm run doctor -- --report is no longer scheduled: DOCTOR_SCHEDULE=off in config.env.",
                ));
                continue;
            }
            is_left = true;
            outcome.findings.push(Finding::warn(
                "doctor-schedule-left-over",
                format!(
                    "npm run doctor -- --report is scheduled ({}), although DOCTOR_SCHEDULE=off in config.env.",
                    place.label
                ),
                if place.can_write(effects) {
                    "Run npm run doctor -- --fix, or npm start, to remove it."
                } else {
                    "Run sudo npm run doctor -- --fix to remove it."
                },
            ));
        }
        if !is_left {
            outcome.findings.push(Finding::note(
                "doctor-schedule-off",
                "npm run doctor -- --report is not scheduled: DOCTOR_SCHEDULE=off in config.env, so OneUptime Health does not hear what only this server sees.",
            ));
        }
        return outcome;
    }

    let Some((every, every_minutes)) = every_opt else {
        return outcome;
    };
    if !is_schedulable_folder(&folder_str) {
        outcome.findings.push(Finding::warn(
            "doctor-schedule-folder-unsupported",
            format!("npm run doctor -- --report cannot be scheduled for {folder_str}: a schedule cannot hold some of the characters in its path."),
            "Move OneUptime to a folder whose path has only letters, digits, spaces and . _ - /, or run npm run doctor -- --report from a scheduler of your own.",
        ));
        return outcome;
    }

    let docker = effects.which("docker", path_env);
    let node_bin = effects
        .which("node", path_env)
        .unwrap_or_else(|| effects.exec_path().to_string());
    let docker_settings: Vec<(String, String)> = DOCKER_SETTINGS
        .iter()
        .filter_map(|name| {
            let val = env.get(*name)?.trim();
            is_schedulable_value(val).then(|| ((*name).to_string(), val.to_string()))
        })
        .collect();
    let files = doctor_schedule_files_of(
        &folder_str,
        &node_bin,
        &schedule_path_of(&node_bin, docker.as_deref()),
        &docker_settings,
        effects.home(),
        effects.user(),
        &every,
        every_minutes,
    );
    let runs = every_words_of(every_minutes);

    let write_place = |place: &SchedulePlace| -> Option<String> {
        match &place.kind {
            SchedulePlaceKind::Systemd { .. } => {
                if let Err(err) = effects.write(
                    &Path::new(SYSTEMD_DIRECTORY).join(DOCTOR_SYSTEMD_SERVICE),
                    &files.systemd_service,
                ) {
                    return Some(format!("{SYSTEMD_DIRECTORY} could not be written ({err})"));
                }
                if let Err(err) = effects.write(
                    &Path::new(SYSTEMD_DIRECTORY).join(DOCTOR_SYSTEMD_TIMER),
                    &files.systemd_timer,
                ) {
                    return Some(format!("{SYSTEMD_DIRECTORY} could not be written ({err})"));
                }
                for args in [
                    &["daemon-reload"][..],
                    &["enable", DOCTOR_SYSTEMD_TIMER][..],
                    &["restart", DOCTOR_SYSTEMD_TIMER][..],
                ] {
                    let res = effects.run("systemctl", args, None);
                    if !res.succeeded() {
                        return Some(format!(
                            "systemctl {} said: {}",
                            args.join(" "),
                            said_by(&res)
                        ));
                    }
                }
                None
            }
            SchedulePlaceKind::Cron { .. } => effects
                .write(Path::new(DOCTOR_CRON_FILE), &files.cron)
                .err()
                .map(|err| format!("{DOCTOR_CRON_FILE} could not be written ({err})")),
            SchedulePlaceKind::Crontab { user, text, .. } => {
                let updated = crontab_with_block(
                    text.as_deref().unwrap_or_default(),
                    &begin_line,
                    &end_line,
                    &files.crontab_block,
                );
                let res = write_crontab(effects, user.as_deref(), &updated);
                (!res.succeeded()).then(|| format!("crontab said: {}", said_by(&res)))
            }
        }
    };

    let chosen: SchedulePlace = if let Some(existing) = ours.first().copied() {
        let up_to_date = match &existing.kind {
            SchedulePlaceKind::Systemd { service, timer, .. } => {
                service.as_deref() == Some(files.systemd_service.as_str())
                    && timer.as_deref() == Some(files.systemd_timer.as_str())
            }
            SchedulePlaceKind::Cron { text, .. } => text == &files.cron,
            SchedulePlaceKind::Crontab { block, .. } => {
                block.as_ref().is_some_and(|b| b == &files.crontab_block)
            }
        };
        if !up_to_date {
            let text = existing.text();
            let scheduled_every = scheduled_every_of(&text);
            let path_val = scheduled_path_of(&text);
            let missing_bins: Vec<&str> = ["docker", "node"]
                .into_iter()
                .filter(|name| {
                    path_val.as_deref().is_some_and(|pv| {
                        !pv.split(':').any(|dir| {
                            !dir.is_empty() && effects.exists(&Path::new(dir).join(name))
                        })
                    })
                })
                .collect();
            let ood_why = if let Some(wf) = existing.written_folder().filter(|wf| *wf != folder_str)
            {
                Some(format!("it checks {wf}, which is gone"))
            } else if scheduled_every != Some(every_minutes) {
                Some(match scheduled_every {
                    Some(mins) => format!(
                        "it runs {}, and DOCTOR_SCHEDULE is {every}",
                        every_words_of(mins)
                    ),
                    None => "an older npm start wrote it".to_string(),
                })
            } else if !missing_bins.is_empty() {
                Some(format!(
                    "the PATH it runs with finds no {}",
                    missing_bins.join(" and no ")
                ))
            } else if path_val.is_none()
                || !text.contains(&resolved.join(DOCTOR_SCRIPT_REL).display().to_string())
                || !text.contains("--report")
            {
                Some("an older npm start wrote it".to_string())
            } else {
                None
            };

            if apply && existing.can_write(effects) {
                if let Some(problem) = write_place(existing) {
                    outcome.findings.push(Finding::warn(
                        "doctor-schedule-failed",
                        format!(
                            "The schedule of npm run doctor -- --report ({}) could not be brought up to date: {problem}.",
                            existing.label
                        ),
                        "Run npm run doctor -- --fix to try again.",
                    ));
                    return outcome;
                }
                let why = ood_why.unwrap_or_else(|| {
                    "node or docker has moved since npm start wrote it".to_string()
                });
                outcome.lines.push(changed_line(&format!(
                    "Checks: npm run doctor -- --report now runs {runs} ({}): {why}.",
                    existing.label
                )));
            } else if let Some(why) = ood_why {
                outcome.findings.push(Finding::warn(
                    "doctor-schedule-out-of-date",
                    format!(
                        "The schedule of npm run doctor -- --report ({}) is out of date: {why}.",
                        existing.label
                    ),
                    if existing.can_write(effects) {
                        "Run npm run doctor -- --fix, or npm start."
                    } else {
                        "Run sudo npm run doctor -- --fix."
                    },
                ));
                return outcome;
            }
        }
        existing.clone()
    } else {
        let has_systemd = effects.exists(Path::new("/run/systemd/system"));
        let free_systemd = !places.iter().any(SchedulePlace::is_systemd);
        let free_cron = !places.iter().any(SchedulePlace::is_cron);
        let own_crontab = places
            .iter()
            .find(|p| matches!(&p.kind, SchedulePlaceKind::Crontab { .. }));
        let candidate = if effects.is_root() && has_systemd && free_systemd {
            Some(SchedulePlace {
                label: format!("systemd timer {DOCTOR_SYSTEMD_TIMER}"),
                kind: SchedulePlaceKind::Systemd {
                    service: None,
                    timer: None,
                    written_folder: Some(folder_str.clone()),
                },
            })
        } else if effects.is_root() && effects.exists(Path::new(CRON_DIRECTORY)) && free_cron {
            Some(SchedulePlace {
                label: DOCTOR_CRON_FILE.to_string(),
                kind: SchedulePlaceKind::Cron {
                    text: String::new(),
                    written_folder: Some(folder_str.clone()),
                },
            })
        } else {
            own_crontab.filter(|p| p.can_write(effects)).cloned()
        };

        let Some(place) = candidate else {
            let crontab_err = own_crontab.and_then(|p| match &p.kind {
                SchedulePlaceKind::Crontab { error, .. } => error.as_deref(),
                _ => None,
            });
            outcome.findings.push(Finding::warn(
                "doctor-not-scheduled",
                match crontab_err {
                    Some(err) => format!("Nothing runs npm run doctor -- --report on this server, and npm start could not schedule it: crontab -l said {err}."),
                    None => "Nothing runs npm run doctor -- --report on this server, and npm start cannot schedule it: there is no systemd it may use (as root) and no cron.".to_string(),
                },
                "Install cron (or run npm start as root), or run npm run doctor -- --report from a scheduler of your own; DOCTOR_SCHEDULE=off in config.env turns this off.",
            ));
            return outcome;
        };

        if !apply {
            outcome.findings.push(Finding::warn(
                "doctor-not-scheduled",
                "Nothing runs npm run doctor -- --report on this server, so OneUptime Health does not hear what only the server sees: its containers, its disk and its certificate.",
                format!("Run npm start (or npm run doctor -- --fix) to run it {runs}. DOCTOR_SCHEDULE=off in config.env turns this off."),
            ));
            return outcome;
        }
        if let Some(problem) = write_place(&place) {
            outcome.findings.push(Finding::warn(
                "doctor-schedule-failed",
                format!(
                    "npm run doctor -- --report could not be scheduled ({}): {problem}.",
                    place.label
                ),
                "Run npm run doctor -- --fix to try again, or run npm run doctor -- --report from a scheduler of your own.",
            ));
            return outcome;
        }
        outcome.lines.push(changed_line(&format!(
            "Checks: npm run doctor -- --report now runs {runs} ({}), and tells OneUptime Health what it finds. DOCTOR_SCHEDULE=off in config.env turns it off.",
            place.label
        )));
        place
    };

    for extra in ours.iter().skip(1).copied() {
        if apply && extra.can_write(effects) && remove_place(extra).is_none() {
            outcome.lines.push(changed_line(&format!(
                "Checks: npm run doctor -- --report was scheduled twice; the one in {} was removed.",
                extra.label
            )));
        } else {
            outcome.findings.push(Finding::warn(
                "doctor-schedule-twice",
                format!(
                    "npm run doctor -- --report is scheduled twice: in {} and in {}.",
                    chosen.label, extra.label
                ),
                if extra.can_write(effects) {
                    "Run npm run doctor -- --fix to keep one."
                } else {
                    "Run sudo npm run doctor -- --fix to keep one."
                },
            ));
        }
    }

    if apply && chosen.is_systemd() && chosen.can_write(effects) {
        let enabled = effects.run("systemctl", &["is-enabled", DOCTOR_SYSTEMD_TIMER], None);
        let active = effects.run("systemctl", &["is-active", DOCTOR_SYSTEMD_TIMER], None);
        if enabled.error.is_none()
            && active.error.is_none()
            && (enabled.stdout.trim() != "enabled" || active.stdout.trim() != "active")
            && effects
                .run(
                    "systemctl",
                    &["enable", "--now", DOCTOR_SYSTEMD_TIMER],
                    None,
                )
                .succeeded()
        {
            outcome.lines.push(changed_line(&format!(
                "Checks: the {} was off, and is on again: npm run doctor -- --report runs {runs}.",
                chosen.label
            )));
        }
    }

    if chosen.is_systemd() {
        let enabled = effects.run("systemctl", &["is-enabled", DOCTOR_SYSTEMD_TIMER], None);
        let active = effects.run("systemctl", &["is-active", DOCTOR_SYSTEMD_TIMER], None);
        if enabled.error.is_some() || active.error.is_some() {
            let failed = if enabled.error.is_some() {
                &enabled
            } else {
                &active
            };
            outcome.findings.push(Finding::warn(
                "doctor-schedule-not-running",
                format!(
                    "Whether the {} runs could not be checked: systemctl {}.",
                    chosen.label,
                    said_by(failed)
                ),
                format!("Run systemctl status {DOCTOR_SYSTEMD_TIMER} to see it."),
            ));
        } else if enabled.stdout.trim() != "enabled" || active.stdout.trim() != "active" {
            let e_str = {
                let s = enabled.stdout.trim();
                if s.is_empty() {
                    "not enabled"
                } else {
                    s
                }
            };
            let a_str = {
                let s = active.stdout.trim();
                if s.is_empty() {
                    "not active"
                } else {
                    s
                }
            };
            outcome.findings.push(Finding::warn(
                "doctor-schedule-not-running",
                format!(
                    "The {} is not running ({e_str}, {a_str}), so OneUptime Health does not hear what this server sees.",
                    chosen.label
                ),
                format!("Run sudo npm run doctor -- --fix, or sudo systemctl enable --now {DOCTOR_SYSTEMD_TIMER}."),
            ));
        } else {
            outcome.findings.push(Finding::ok(
                "doctor-scheduled",
                format!(
                    "npm run doctor -- --report runs {runs} ({}), and tells OneUptime Health what it finds.",
                    chosen.label
                ),
            ));
        }
    } else if effects.is_cron_running() == Some(false) {
        let subject = if chosen.is_cron() {
            chosen.label.clone()
        } else {
            format!("The schedule in {}", chosen.label)
        };
        outcome.findings.push(Finding::warn(
            "doctor-schedule-not-running",
            format!("{subject} runs npm run doctor -- --report, but cron does not run on this server, so it never does."),
            "Start cron (sudo service cron start, or crond), and have it start with the server.",
        ));
    } else {
        outcome.findings.push(Finding::ok(
            "doctor-scheduled",
            format!(
                "npm run doctor -- --report runs {runs} ({}), and tells OneUptime Health what it finds.",
                chosen.label
            ),
        ));
    }

    outcome
}
