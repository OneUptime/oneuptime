//! Container run diagnostics (`ContainerRuns.js`), `ENCRYPTION_SECRET`
//! mismatch detection (`Doctor.js::encryptionSecretMismatchFindings`), bundled
//! probe URL checks, and interactive/scripted follow-up fixes (`DoctorFixes.js`).

use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use serde_json::Value;

use super::finding::{Finding, Level};
use super::services::{log_details_of, log_lines_of, COMMAND_TIMEOUT};
use crate::compose::{compose, file_name_of, words, NO_OVERLAY, OVERLAY_SETTING};
use crate::console::{listed, Console, NOTE, OK, STOP};
use crate::files::rewrite_config;
use crate::ingress::{
    follow_ingress_port, published_ingress_of, reads_proxy_protocol, INGRESS_PORT_SETTING,
    PROXY_PROTOCOL_SETTING,
};
use crate::install::{compare_semver_strings, parse_release_version};
use crate::memory_budget::{LOW_RAM_OVERRIDE, LOW_RAM_TURN_ON, PRODUCTS_SETTING};
use crate::runner::{Command, Finished, Runner};
use crate::settings::{Environment, Settings};
use crate::{CONFIG_FILE, GUIDES_ORIGIN};

/// A restart within this many milliseconds is reported (`RESTARTED_WITHIN_MS`).
pub const RESTARTED_WITHIN_MS: i64 = 24 * 60 * 60 * 1000;
/// A container using more than this percent of its memory limit is warned (`MEMORY_WARN_PERCENT`).
pub const MEMORY_WARN_PERCENT: f64 = 90.0;
const LINES_BEFORE_RESTART_MS: i64 = 60 * 1000;
const LINES_BEFORE_RESTART: usize = 200;
const OOM_BEFORE_DIE_MS: i64 = 60 * 1000;
const APP_SERVICE: &str = "app";
const INGRESS_SERVICE: &str = "ingress";
const INGRESS_CONTAINER_PORT: u32 = 7849;
const COMPOSE_FILES_LABEL: &str = "com.docker.compose.project.config_files";
const FIX_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// What OneUptime logs when `ENCRYPTION_SECRET` does not match the database.
pub const ENCRYPTION_SECRET_MISMATCH_LINE: &str =
    "ENCRYPTION_SECRET is not the key this database was encrypted with";

const LOW_RAM_LIMITED_SERVICES: [&str; 6] = [
    "postgres",
    "valkey",
    "clickhouse",
    "app",
    "probe-1",
    "ingress",
];

fn memory_limit_setting(service: &str) -> Option<&'static str> {
    match service {
        "probe-1" => Some("GLOBAL_PROBE_1_MEMORY_LIMIT"),
        _ => None,
    }
}

fn memory_setting(service: &str) -> Option<&'static str> {
    match service {
        "clickhouse" => Some("CLICKHOUSE_MAX_SERVER_MEMORY_USAGE"),
        "valkey" => Some("VALKEY_MAX_MEMORY"),
        "postgres" => Some("POSTGRES_SHARED_BUFFERS"),
        _ => None,
    }
}

fn probe_service_of_url_setting(key: &str) -> Option<&'static str> {
    match key {
        "GLOBAL_PROBE_1_ONEUPTIME_URL" => Some("probe-1"),
        "GLOBAL_PROBE_2_ONEUPTIME_URL" => Some("probe-2"),
        _ => None,
    }
}

fn strip_leading_slash(name: &str) -> String {
    name.strip_prefix('/').unwrap_or(name).to_string()
}

fn field_str<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn number_i64(value: Option<&Value>) -> Option<i64> {
    match value {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Some(Value::String(s)) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn number_u64(value: Option<&Value>) -> u64 {
    match value {
        Some(Value::Number(n)) => n
            .as_u64()
            .or_else(|| n.as_f64().filter(|f| *f >= 0.0).map(|f| f as u64))
            .unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<u64>().unwrap_or(0),
        _ => 0,
    }
}

fn reason_of_result(result: &Finished) -> String {
    if result.succeeded() {
        return "its answer could not be read".to_string();
    }
    if let Some(line) = result
        .stderr
        .split('\n')
        .map(str::trim)
        .find(|line| !line.is_empty())
    {
        return line.to_string();
    }
    if let Some(error) = &result.error {
        return error.clone();
    }
    match result.status {
        Some(code) => format!("exit code {code}"),
        None => "exit code unknown".to_string(),
    }
}

fn not_read_note(what: &str, command: &str, result: &Finished) -> Finding {
    Finding::note(
        "container-runs-unchecked",
        format!(
            "{what} could not be read ({command}: {}).",
            reason_of_result(result)
        ),
    )
}

fn parse_rfc3339_ms(text: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(text.trim())
        .ok()
        .map(|dt| dt.timestamp_millis())
}

/// `RunningVersion.js::versionOfContainer` for an inspected container or image JSON.
pub fn version_of_container(entry: &Value) -> String {
    let config = entry.get("Config");
    if let Some(env_list) = config.and_then(|c| c.get("Env")).and_then(Value::as_array) {
        for item in env_list {
            if let Some(raw) = item.as_str() {
                if let Some(rest) = raw.strip_prefix("APP_VERSION=") {
                    if let Some(version) = parse_release_version(rest) {
                        return version;
                    }
                }
            }
        }
    }
    config
        .and_then(|c| c.get("Labels"))
        .and_then(|l| l.get("org.opencontainers.image.version"))
        .and_then(Value::as_str)
        .and_then(parse_release_version)
        .unwrap_or_default()
}

/// Parsed fields from `docker inspect <containers>` (`ContainerRuns.js::inspectedOf`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectedContainer {
    pub name: String,
    pub id: String,
    pub restart_count: u64,
    pub started_at: String,
    pub oom_killed: bool,
    pub exit_code: Option<i64>,
    pub memory_limit: u64,
    pub image: String,
    pub image_id: String,
    pub version: String,
    pub revision: String,
}

/// Parses `docker inspect <containers>` JSON array (`inspectedOf`).
pub fn inspected_of(output: &str) -> Vec<InspectedContainer> {
    let trimmed = output.trim();
    let Ok(Value::Array(list)) =
        serde_json::from_str::<Value>(if trimmed.is_empty() { "[]" } else { trimmed })
    else {
        return Vec::new();
    };
    list.into_iter()
        .filter_map(|entry| {
            let name_raw = entry.get("Name").and_then(Value::as_str)?;
            if name_raw.is_empty() {
                return None;
            }
            let state = entry.get("State");
            let host_config = entry.get("HostConfig");
            let config = entry.get("Config");
            let labels = config.and_then(|c| c.get("Labels"));
            Some(InspectedContainer {
                name: strip_leading_slash(name_raw),
                id: field_str(&entry, "Id").to_string(),
                restart_count: number_u64(entry.get("RestartCount")),
                started_at: state.map_or("", |s| field_str(s, "StartedAt")).to_string(),
                oom_killed: state
                    .and_then(|s| s.get("OOMKilled"))
                    .and_then(Value::as_bool)
                    == Some(true),
                exit_code: state.and_then(|s| number_i64(s.get("ExitCode"))),
                memory_limit: host_config.map_or(0, |h| number_u64(h.get("Memory"))),
                image: config.map_or("", |c| field_str(c, "Image")).to_string(),
                image_id: field_str(&entry, "Image").to_string(),
                version: version_of_container(&entry),
                revision: labels
                    .map_or("", |l| field_str(l, "org.opencontainers.image.revision"))
                    .to_string(),
            })
        })
        .collect()
}

/// Parsed Docker event (`ContainerRuns.js::eventsOf`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DockerEvent {
    pub action: String,
    pub id: String,
    pub name: String,
    pub exit_code: Option<i64>,
    pub time_ms: i64,
}

/// Parses `docker events --format {{json .}}` line-delimited JSON (`eventsOf`).
pub fn events_of(output: &str) -> Vec<DockerEvent> {
    output
        .split('\n')
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|value| value.is_object())
        .map(|event| {
            let actor = event.get("Actor");
            let attrs = actor.and_then(|a| a.get("Attributes"));
            let action = event
                .get("Action")
                .or_else(|| event.get("status"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let id = actor
                .and_then(|a| a.get("ID"))
                .or_else(|| event.get("id"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let name = attrs
                .and_then(|a| a.get("name"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let exit_code = attrs.and_then(|a| number_i64(a.get("exitCode")));
            let time_ms = if let Some(nano) = number_i64(event.get("timeNano")) {
                nano.div_euclid(1_000_000)
            } else {
                number_i64(event.get("time"))
                    .unwrap_or(0)
                    .saturating_mul(1000)
            };
            DockerEvent {
                action,
                id,
                name,
                exit_code,
                time_ms,
            }
        })
        .collect()
}

/// Parses `docker stats --no-stream --format {{json .}}` (`memoryPercentsOf`).
pub fn memory_percents_of(output: &str) -> HashMap<String, f64> {
    let mut percents = HashMap::new();
    for line in output.split('\n') {
        let Ok(stats) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(name) = stats
            .get("Name")
            .and_then(Value::as_str)
            .filter(|n| !n.is_empty())
        else {
            continue;
        };
        let raw_perc = stats
            .get("MemPerc")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        let numeric: String = raw_perc
            .chars()
            .take_while(|c| c.is_ascii_digit() || matches!(c, '.' | '+' | '-'))
            .collect();
        if let Ok(percent) = numeric.parse::<f64>() {
            if percent.is_finite() {
                percents.insert(strip_leading_slash(name), percent);
            }
        }
    }
    percents
}

fn size_of_bytes(bytes: u64) -> String {
    let gib = bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    if gib >= 1.0 {
        if (gib.fract()).abs() < f64::EPSILON {
            format!("{} GiB", gib as u64)
        } else {
            format!("{gib:.1} GiB")
        }
    } else {
        format!("{} MiB", (bytes as f64 / (1024.0 * 1024.0)).round() as u64)
    }
}

fn ago_of(since_ms: i64) -> String {
    let minutes = (since_ms.div_euclid(60_000)).max(0);
    if minutes < 1 {
        return "less than a minute".to_string();
    }
    if minutes < 60 {
        return format!(
            "{minutes} {}",
            if minutes == 1 { "minute" } else { "minutes" }
        );
    }
    let hours = minutes / 60;
    format!("{hours} {}", if hours == 1 { "hour" } else { "hours" })
}

/// How a service's last run before `started_at_ms` ended (`lastEndOf`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LastEnd {
    pub exit_code: Option<i64>,
    pub killed_for_memory: bool,
}

/// Determines the previous run's exit code and OOM status from Docker events.
pub fn last_end_of(
    container: &InspectedContainer,
    events: &[DockerEvent],
    started_at_ms: i64,
) -> LastEnd {
    let of_container: Vec<&DockerEvent> = events
        .iter()
        .filter(|event| {
            (!event.id.is_empty() && !container.id.is_empty() && event.id == container.id)
                || (!event.name.is_empty() && event.name == container.name)
        })
        .collect();
    let mut dies: Vec<&DockerEvent> = of_container
        .iter()
        .copied()
        .filter(|event| event.action == "die" && event.time_ms <= started_at_ms + 5_000)
        .collect();
    dies.sort_by_key(|a| std::cmp::Reverse(a.time_ms));
    let Some(die) = dies.first().copied() else {
        return LastEnd {
            exit_code: None,
            killed_for_memory: container.oom_killed,
        };
    };
    let oom = container.oom_killed
        || of_container.iter().any(|event| {
            event.action == "oom"
                && event.time_ms <= die.time_ms + 1_000
                && event.time_ms >= die.time_ms - OOM_BEFORE_DIE_MS
        });
    LastEnd {
        exit_code: die.exit_code,
        killed_for_memory: oom,
    }
}

fn uses_low_ram_override(compose_file: Option<&str>, separator: Option<&str>) -> bool {
    let sep = separator
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(":");
    compose_file
        .unwrap_or_default()
        .split(sep)
        .any(|file| file_name_of(file) == LOW_RAM_OVERRIDE)
}

fn low_ram_profile_off_of(settings: &Settings) -> String {
    if uses_low_ram_override(
        settings.get("COMPOSE_FILE"),
        settings.get("COMPOSE_PATH_SEPARATOR"),
    ) {
        format!("take {LOW_RAM_OVERRIDE} out of COMPOSE_FILE in {CONFIG_FILE}")
    } else {
        format!(
            "set {OVERLAY_SETTING}={NO_OVERLAY}, and {PRODUCTS_SETTING} to the products you want, in {CONFIG_FILE}"
        )
    }
}

/// Advice for a service that hit or is near its memory limit (`memoryFixOf`).
pub fn memory_fix_of(
    service: &str,
    container: &InspectedContainer,
    settings: &Settings,
    compose_file: Option<&str>,
    compose_path_separator: Option<&str>,
) -> String {
    let profile_on = uses_low_ram_override(compose_file, compose_path_separator);
    let low_ram = profile_on && LOW_RAM_LIMITED_SERVICES.contains(&service);
    let limit_setting = memory_limit_setting(service);
    let setting = memory_setting(service);

    if container.memory_limit > 0 {
        if let Some(limit_setting) = limit_setting {
            return format!(
                "Its container may use {}: raise {limit_setting} in {CONFIG_FILE}, then run npm start.",
                size_of_bytes(container.memory_limit)
            );
        }
        if low_ram {
            return format!(
                "The low-RAM profile ({LOW_RAM_OVERRIDE}) holds its container to {}. On a server with more memory, {}, then run npm start.",
                size_of_bytes(container.memory_limit),
                low_ram_profile_off_of(settings)
            );
        }
        return format!(
            "Its container may use {}: raise its mem_limit, then run npm start.",
            size_of_bytes(container.memory_limit)
        );
    }

    let give_it_more = match setting {
        Some(setting) => format!(
            "The server ran out of memory: give it more, or lower {setting} in {CONFIG_FILE} and run npm start."
        ),
        None => "The server ran out of memory: give it more.".to_string(),
    };
    if profile_on {
        give_it_more
    } else {
        format!(
            "{give_it_more} On a small server, turn on the low-RAM profile: set {LOW_RAM_TURN_ON} in {CONFIG_FILE}, then run npm start."
        )
    }
}

/// Warnings for running services that restarted in the last 24 hours (`restartFindings`).
#[allow(clippy::too_many_arguments)]
pub fn restart_findings(
    services: &[String],
    containers: &[Value],
    inspected: &[InspectedContainer],
    events: &[DockerEvent],
    lines_before: &mut dyn FnMut(&InspectedContainer) -> Vec<String>,
    settings: &Settings,
    now: DateTime<Utc>,
    compose_file: Option<&str>,
    compose_path_separator: Option<&str>,
) -> Vec<Finding> {
    let mut findings = Vec::new();
    let now_ms = now.timestamp_millis();
    for service in services {
        let Some(listed_entry) = containers.iter().find(|entry| {
            field_str(entry, "Service") == service
                && field_str(entry, "State").eq_ignore_ascii_case("running")
        }) else {
            continue;
        };
        let container_name = strip_leading_slash(field_str(listed_entry, "Name"));
        let Some(container) = inspected.iter().find(|entry| entry.name == container_name) else {
            continue;
        };
        if container.restart_count == 0 {
            continue;
        }
        let Some(started_at_ms) = parse_rfc3339_ms(&container.started_at) else {
            continue;
        };
        if started_at_ms < now_ms - RESTARTED_WITHIN_MS {
            continue;
        }
        let end = last_end_of(container, events, started_at_ms);
        let lines = lines_before(container);
        let how = if end.killed_for_memory {
            format!(
                ", after it was killed for running out of memory (exit code {})",
                end.exit_code.unwrap_or(137)
            )
        } else if let Some(code) = end.exit_code {
            format!(", after its last run ended with exit code {code}")
        } else {
            String::new()
        };
        let fix = if end.killed_for_memory {
            memory_fix_of(
                service,
                container,
                settings,
                compose_file,
                compose_path_separator,
            )
        } else {
            format!("Read the lines above. For more, run npm run logs -- {service}.")
        };
        let times = if container.restart_count == 1 {
            "time"
        } else {
            "times"
        };
        let lines_suffix = if lines.is_empty() {
            ""
        } else {
            " Its last lines before that:"
        };
        let mut entry = Finding::warn(
            "service-restarted",
            format!(
                "The {service} service restarted {} {times}: it last started {} ago{how}.{lines_suffix}",
                container.restart_count,
                ago_of(now_ms - started_at_ms)
            ),
            fix,
        );
        entry.component = Some(service.clone());
        entry.details = lines;
        findings.push(entry);
    }
    findings
}

/// Warnings for running services using more than 90% of their container memory limit (`memoryFindings`).
pub fn memory_findings(
    services: &[String],
    containers: &[Value],
    inspected: &[InspectedContainer],
    percents: &HashMap<String, f64>,
    settings: &Settings,
    compose_file: Option<&str>,
    compose_path_separator: Option<&str>,
) -> Vec<Finding> {
    let mut findings = Vec::new();
    for service in services {
        let Some(listed_entry) = containers.iter().find(|entry| {
            field_str(entry, "Service") == service
                && field_str(entry, "State").eq_ignore_ascii_case("running")
        }) else {
            continue;
        };
        let container_name = strip_leading_slash(field_str(listed_entry, "Name"));
        let Some(container) = inspected.iter().find(|entry| entry.name == container_name) else {
            continue;
        };
        let Some(&percent) = percents.get(&container.name) else {
            continue;
        };
        if container.memory_limit == 0 || percent <= MEMORY_WARN_PERCENT {
            continue;
        }
        let mut entry = Finding::warn(
            "service-memory-near-limit",
            format!(
                "The {service} service uses {}% of its {} memory limit, so it is close to being killed for memory.",
                percent.round() as i64,
                size_of_bytes(container.memory_limit)
            ),
            memory_fix_of(service, container, settings, compose_file, compose_path_separator),
        );
        entry.component = Some(service.clone());
        findings.push(entry);
    }
    findings
}

fn repository_of(image: &str) -> &str {
    let name = image.split('@').next().unwrap_or(image);
    match (name.rfind(':'), name.rfind('/')) {
        (Some(colon), Some(slash)) if colon > slash => &name[..colon],
        (Some(colon), None) => &name[..colon],
        _ => name,
    }
}

fn is_oneuptime_image(image: &str) -> bool {
    let repo = repository_of(image);
    let tail = match repo.rfind("oneuptime/") {
        Some(pos) if pos == 0 || repo.as_bytes()[pos - 1] == b'/' => {
            &repo[pos + "oneuptime/".len()..]
        }
        _ => return false,
    };
    !tail.is_empty() && !tail.contains('/')
}

fn listed_ref_of(image: &str) -> String {
    let trimmed = image.trim();
    let stripped = trimmed
        .strip_prefix("index.docker.io/")
        .or_else(|| trimmed.strip_prefix("docker.io/"))
        .unwrap_or(trimmed);
    let has_tag = match (stripped.rfind(':'), stripped.rfind('/')) {
        (Some(colon), Some(slash)) => colon > slash,
        (Some(_), None) => true,
        _ => false,
    };
    if has_tag {
        stripped.to_string()
    } else {
        format!("{stripped}:latest")
    }
}

fn short_id_of(image_id: &str) -> String {
    let bare = image_id.strip_prefix("sha256:").unwrap_or(image_id);
    bare.chars().take(12).collect()
}

/// Parses `docker compose config --format json` for each service's image (`renderedImagesOf`).
pub fn rendered_images_of(output: &str) -> HashMap<String, String> {
    let Ok(config) = serde_json::from_str::<Value>(output) else {
        return HashMap::new();
    };
    config
        .get("services")
        .and_then(Value::as_object)
        .map(|services| {
            services
                .iter()
                .filter_map(|(service, def)| {
                    def.get("image")
                        .and_then(Value::as_str)
                        .filter(|img| !img.is_empty())
                        .map(|img| (service.clone(), img.to_string()))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Parsed entry from `docker image inspect` (`localImagesOf`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalImage {
    pub id: String,
    pub tags: Vec<String>,
    pub release: String,
}

/// Parses `docker image inspect <images>` JSON array (`localImagesOf`).
pub fn local_images_of(output: &str) -> Vec<LocalImage> {
    let trimmed = output.trim();
    let Ok(Value::Array(list)) =
        serde_json::from_str::<Value>(if trimmed.is_empty() { "[]" } else { trimmed })
    else {
        return Vec::new();
    };
    list.into_iter()
        .filter_map(|entry| {
            let id = entry
                .get("Id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())?;
            let tags = entry
                .get("RepoTags")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            Some(LocalImage {
                id: id.to_string(),
                tags,
                release: version_of_container(&entry),
            })
        })
        .collect()
}

/// Warning when OneUptime's own services run different releases or stale images (`imageFindings`).
pub fn image_findings(
    services: &[String],
    containers: &[Value],
    inspected: &[InspectedContainer],
    rendered: &HashMap<String, String>,
    local: &[LocalImage],
    local_is_all: bool,
    app_tag: Option<&str>,
) -> Vec<Finding> {
    enum NextImage<'a> {
        Local(&'a LocalImage),
        NotPulled,
    }
    struct OwnService<'a> {
        service: String,
        container: &'a InspectedContainer,
        wanted: Option<String>,
        next: Option<NextImage<'a>>,
    }

    let mut ours: Vec<OwnService<'_>> = Vec::new();
    for service in services {
        let Some(entry) = containers.iter().find(|c| {
            field_str(c, "Service") == service
                && field_str(c, "State").eq_ignore_ascii_case("running")
        }) else {
            continue;
        };
        let container_name = strip_leading_slash(field_str(entry, "Name"));
        let Some(container) = inspected.iter().find(|i| i.name == container_name) else {
            continue;
        };
        if !is_oneuptime_image(&container.image) {
            continue;
        }
        let wanted = rendered.get(service).cloned();
        let held = wanted.as_deref().and_then(|wanted_ref| {
            let target = listed_ref_of(wanted_ref);
            local
                .iter()
                .find(|img| img.tags.iter().any(|t| listed_ref_of(t) == target))
        });
        let next = if let Some(held) = held.filter(|img| img.id != container.image_id) {
            Some(NextImage::Local(held))
        } else if held.is_none()
            && local_is_all
            && wanted.as_deref().is_some_and(|w| {
                is_oneuptime_image(w)
                    && !w.contains('@')
                    && listed_ref_of(w) != listed_ref_of(&container.image)
            })
        {
            Some(NextImage::NotPulled)
        } else {
            None
        };
        ours.push(OwnService {
            service: service.clone(),
            container,
            wanted,
            next,
        });
    }

    let mut releases: Vec<String> = Vec::new();
    for entry in &ours {
        if !entry.container.version.is_empty() && !releases.contains(&entry.container.version) {
            releases.push(entry.container.version.clone());
        }
    }
    releases.sort_by(|a, b| compare_semver_strings(b, a));

    let expected = ours
        .iter()
        .find(|e| e.service == APP_SERVICE && !e.container.version.is_empty())
        .map(|e| e.container.version.as_str())
        .or_else(|| releases.first().map(String::as_str))
        .unwrap_or_default();

    let odd: Vec<&OwnService<'_>> = ours
        .iter()
        .filter(|e| !e.container.version.is_empty() && e.container.version != expected)
        .collect();
    let stale: Vec<&OwnService<'_>> = ours.iter().filter(|e| e.next.is_some()).collect();

    if odd.is_empty() && stale.is_empty() {
        return Vec::new();
    }

    let mut said: Vec<String> = Vec::new();
    if releases.len() > 1 {
        let parts: Vec<String> = releases
            .iter()
            .map(|release| {
                let on: Vec<String> = ours
                    .iter()
                    .filter(|e| e.container.version == *release)
                    .map(|e| e.service.clone())
                    .collect();
                let verb = if on.len() == 1 { "runs" } else { "run" };
                format!("{} {verb} {release}", listed(&on))
            })
            .collect();
        said.push(format!(
            "OneUptime's services run different releases: {}.",
            parts.join("; ")
        ));
    }

    let stale_services: Vec<String> = stale.iter().map(|e| e.service.clone()).collect();
    if !stale.is_empty() {
        let still = if stale.len() == 1 {
            "it still runs"
        } else {
            "they still run"
        };
        said.push(format!(
            "Compose would start {} on another image now, so {still} the one from before.",
            listed(&stale_services)
        ));
    }

    let details: Vec<String> = ours
        .iter()
        .map(|entry| {
            let release = if entry.container.version.is_empty() {
                "release unknown"
            } else {
                entry.container.version.as_str()
            };
            let now = format!(
                "{}: {}, {release}, image {}",
                entry.service,
                entry.container.image,
                short_id_of(&entry.container.image_id)
            );
            let wanted = entry.wanted.as_deref().unwrap_or_default();
            match &entry.next {
                None => now,
                Some(NextImage::NotPulled) => format!(
                    "{now}; Compose would start it on {wanted} now, which Docker has not pulled yet"
                ),
                Some(NextImage::Local(next)) => {
                    let next_release = if next.release.is_empty() {
                        "release unknown"
                    } else {
                        next.release.as_str()
                    };
                    format!(
                        "{now}; Compose would start it on {wanted} now: {next_release}, image {}",
                        short_id_of(&next.id)
                    )
                }
            }
        })
        .collect();

    let recreated = odd.iter().all(|e| e.next.is_some());
    let app_tag_text = app_tag
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map_or_else(|| "APP_TAG".to_string(), |t| format!("APP_TAG={t}"));
    let fix = if recreated {
        format!(
            "Run npm start: Compose recreates {} on the image it would start {} on now.",
            listed(&stale_services),
            if stale.len() == 1 { "it" } else { "them" }
        )
    } else {
        format!(
            "Run npm run pull, then npm start, so every service runs the image of {app_tag_text} in {CONFIG_FILE}. If one still runs another release, a docker-compose.override.yml, or another file COMPOSE_FILE names, gives it an image of its own: docker compose config --images lists the image of each service."
        )
    };

    let mut finding = Finding::warn(
        "images-differ",
        format!("{} What each runs:", said.join(" ")),
        fix,
    );
    finding.details = details;
    vec![finding]
}

fn is_not_held_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("no such image")
        || lower.contains("no such object")
        || lower.contains("image not known")
}

/// Runs `docker inspect`, `docker events`, `docker stats`, `docker compose config`,
/// and `docker image inspect` for running containers (`ContainerRuns.js::containerRunFindings`).
pub fn container_run_findings(
    runner: &dyn Runner,
    folder: &Path,
    env: &Environment,
    services: &[String],
    containers: &[Value],
    now: DateTime<Utc>,
) -> Vec<Finding> {
    let running: Vec<&Value> = containers
        .iter()
        .filter(|entry| {
            let name = field_str(entry, "Name");
            let service = field_str(entry, "Service");
            !name.is_empty()
                && services.iter().any(|s| s == service)
                && field_str(entry, "State").eq_ignore_ascii_case("running")
        })
        .collect();
    if running.is_empty() {
        return Vec::new();
    }

    let exported = env.exported();
    let run_docker = |args: Vec<String>| -> Finished {
        runner.run(
            &Command::new("docker", args)
                .envs(&exported)
                .cwd(folder.to_path_buf())
                .timeout(COMMAND_TIMEOUT),
        )
    };
    let in_compose = |args: &[&str]| -> Finished {
        runner.run(&compose(folder, env, &words(args)).timeout(COMMAND_TIMEOUT))
    };

    let mut inspect_args = vec!["inspect".to_string()];
    inspect_args.extend(
        running
            .iter()
            .map(|entry| strip_leading_slash(field_str(entry, "Name"))),
    );
    let inspected_result = run_docker(inspect_args);
    let inspected = inspected_of(&inspected_result.stdout);
    if inspected.is_empty() {
        return vec![not_read_note(
            "Whether a service restarted, runs close to its memory limit, or runs another release,",
            "docker inspect",
            &inspected_result,
        )];
    }

    let now_ms = now.timestamp_millis();
    let restarted: Vec<&InspectedContainer> = inspected
        .iter()
        .filter(|c| {
            c.restart_count > 0
                && parse_rfc3339_ms(&c.started_at)
                    .is_some_and(|ms| ms >= now_ms - RESTARTED_WITHIN_MS)
        })
        .collect();
    let events = if restarted.is_empty() {
        Vec::new()
    } else {
        let mut args = vec![
            "events".to_string(),
            "--since".to_string(),
            ((now_ms - RESTARTED_WITHIN_MS).div_euclid(1000)).to_string(),
            "--until".to_string(),
            ((now_ms + 999).div_euclid(1000)).to_string(),
            "--filter".to_string(),
            "type=container".to_string(),
            "--filter".to_string(),
            "event=die".to_string(),
            "--filter".to_string(),
            "event=oom".to_string(),
        ];
        for container in &restarted {
            args.push("--filter".to_string());
            args.push(format!("container={}", container.name));
        }
        args.push("--format".to_string());
        args.push("{{json .}}".to_string());
        let events_result = run_docker(args);
        if events_result.succeeded() {
            events_of(&events_result.stdout)
        } else {
            Vec::new()
        }
    };

    let mut lines_before = |container: &InspectedContainer| -> Vec<String> {
        let Some(started_at_ms) = parse_rfc3339_ms(&container.started_at) else {
            return Vec::new();
        };
        let since_iso = Utc
            .timestamp_millis_opt(started_at_ms - LINES_BEFORE_RESTART_MS)
            .single()
            .map(|dt| dt.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
            .unwrap_or_default();
        let until_iso = Utc
            .timestamp_millis_opt(started_at_ms)
            .single()
            .map(|dt| dt.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
            .unwrap_or_default();
        let result = run_docker(vec![
            "logs".to_string(),
            "--since".to_string(),
            since_iso,
            "--until".to_string(),
            until_iso,
            "--tail".to_string(),
            LINES_BEFORE_RESTART.to_string(),
            container.name.clone(),
        ]);
        if result.succeeded() {
            let combined = format!("{}\n{}", result.stdout, result.stderr);
            log_details_of(&log_lines_of(&combined, LINES_BEFORE_RESTART))
        } else {
            Vec::new()
        }
    };

    let compose_file = env.get("COMPOSE_FILE");
    let compose_sep = env.get("COMPOSE_PATH_SEPARATOR");
    let mut findings = restart_findings(
        services,
        containers,
        &inspected,
        &events,
        &mut lines_before,
        env.config(),
        now,
        compose_file,
        compose_sep,
    );

    let limited: Vec<&InspectedContainer> =
        inspected.iter().filter(|c| c.memory_limit > 0).collect();
    if !limited.is_empty() {
        let mut stats_args = vec![
            "stats".to_string(),
            "--no-stream".to_string(),
            "--format".to_string(),
            "{{json .}}".to_string(),
        ];
        stats_args.extend(limited.iter().map(|c| c.name.clone()));
        let stats_result = run_docker(stats_args);
        if stats_result.succeeded() {
            findings.extend(memory_findings(
                services,
                containers,
                &inspected,
                &memory_percents_of(&stats_result.stdout),
                env.config(),
                compose_file,
                compose_sep,
            ));
        } else {
            findings.push(not_read_note(
                "How close each service runs to its memory limit",
                "docker stats",
                &stats_result,
            ));
        }
    }

    // Running OneUptime image comparison (#12822).
    let ours: Vec<&Value> = running
        .iter()
        .copied()
        .filter(|entry| {
            let name = strip_leading_slash(field_str(entry, "Name"));
            inspected
                .iter()
                .any(|c| c.name == name && is_oneuptime_image(&c.image))
        })
        .collect();
    if !ours.is_empty() {
        let mut image_notes: Vec<Finding> = Vec::new();
        let rendered_result = in_compose(&["config", "--format", "json"]);
        let rendered = if rendered_result.succeeded() {
            rendered_images_of(&rendered_result.stdout)
        } else {
            image_notes.push(not_read_note(
                "Which image Compose would start each service on now",
                "docker compose config",
                &rendered_result,
            ));
            HashMap::new()
        };
        let mut refs: Vec<String> = Vec::new();
        for entry in &ours {
            if let Some(image_ref) = rendered.get(field_str(entry, "Service")) {
                if is_oneuptime_image(image_ref)
                    && !image_ref.contains('@')
                    && !refs.contains(image_ref)
                {
                    refs.push(image_ref.clone());
                }
            }
        }
        let mut local: Vec<LocalImage> = Vec::new();
        let mut local_is_all = false;
        if !refs.is_empty() {
            let mut img_args = vec!["image".to_string(), "inspect".to_string()];
            img_args.extend(refs);
            let images_result = run_docker(img_args);
            let failures: Vec<&str> = images_result
                .stderr
                .split('\n')
                .filter(|line| !line.trim().is_empty() && !is_not_held_line(line))
                .collect();
            local = local_images_of(&images_result.stdout);
            local_is_all = images_result.succeeded()
                || (images_result.error.is_none()
                    && failures.is_empty()
                    && !images_result.stderr.trim().is_empty());
            if !local_is_all {
                let mut filtered = images_result.clone();
                filtered.stderr = failures.join("\n");
                image_notes.push(not_read_note(
                    "Which image Compose would start each service on now",
                    "docker image inspect",
                    &filtered,
                ));
            }
        }
        findings.extend(image_findings(
            services,
            containers,
            &inspected,
            &rendered,
            &local,
            local_is_all,
            env.get("APP_TAG"),
        ));
        findings.extend(image_notes);
    }

    findings
}

/// `Doctor.js::encryptionSecretMismatchFindings`: finding when any stopped/restarting
/// container logged `ENCRYPTION_SECRET_MISMATCH_LINE`.
pub fn encryption_secret_mismatch_findings(
    services: &[String],
    containers: &[Value],
    logs_of: &mut dyn FnMut(&str) -> Vec<String>,
    key_file: &str,
) -> Vec<Finding> {
    let stopped: Vec<String> = services
        .iter()
        .filter(|service| {
            let Some(container) = containers
                .iter()
                .find(|entry| field_str(entry, "Service") == service.as_str())
            else {
                return false;
            };
            let state = field_str(container, "State").to_ascii_lowercase();
            state != "running"
                && state != "created"
                && logs_of(service)
                    .join("\n")
                    .contains(ENCRYPTION_SECRET_MISMATCH_LINE)
        })
        .cloned()
        .collect();

    if stopped.is_empty() {
        return Vec::new();
    }

    let key_file = key_file.trim();
    if !key_file.is_empty() {
        return vec![Finding::fix(
            "encryption-secret-mismatch",
            format!(
                "ENCRYPTION_SECRET, read from {key_file} (ENCRYPTION_SECRET_FILE in {CONFIG_FILE}), is not the key this database was encrypted with, so {} stopped at start: stored credentials read as empty, password sign-ins fail, and API, probe and ingestion keys do not match.",
                stopped.join(", ")
            ),
            format!(
                "Put the value ENCRYPTION_SECRET had when the data was written (your config.env backup or your secret store) back in that file, then run npm start. {GUIDES_ORIGIN}/docs/self-hosted/secrets#when-encryption_secret-does-not-match-the-database"
            ),
        )];
    }

    vec![Finding::fix(
        "encryption-secret-mismatch",
        format!(
            "ENCRYPTION_SECRET in {CONFIG_FILE} is not the key this database was encrypted with, so {} stopped at start: stored credentials read as empty, password sign-ins fail, and API, probe and ingestion keys do not match.",
            stopped.join(", ")
        ),
        format!(
            "Set ENCRYPTION_SECRET in {CONFIG_FILE} back to the value it had when the data was written (your config.env backup or your secret store), then run npm start. {GUIDES_ORIGIN}/docs/self-hosted/secrets#when-encryption_secret-does-not-match-the-database"
        ),
    )]
}

// ============================================================================
// DoctorFixes.js parity: probeUrlFindings, fixes_of, make_fixes
// ============================================================================

fn container_of<'a>(containers: &'a [Value], service: &str) -> Option<&'a Value> {
    containers
        .iter()
        .find(|entry| field_str(entry, "Service") == service)
}

fn published_port_of(container: &Value, container_port: u32) -> Option<u32> {
    let publishers = container.get("Publishers").and_then(Value::as_array)?;
    publishers.iter().find_map(|entry| {
        let target = number_u64(entry.get("TargetPort")) as u32;
        let published = number_u64(entry.get("PublishedPort")) as u32;
        (target == container_port && published > 0).then_some(published)
    })
}

fn ingress_runs_where_config_says(containers: &[Value], settings: &Settings) -> bool {
    let Some(ingress) = container_of(containers, INGRESS_SERVICE) else {
        return false;
    };
    let Some((_, wanted_port)) = published_ingress_of(settings.get(INGRESS_PORT_SETTING)) else {
        return false;
    };
    field_str(ingress, "State").eq_ignore_ascii_case("running")
        && published_port_of(ingress, INGRESS_CONTAINER_PORT) == Some(wanted_port)
}

/// `DoctorFixes.js::probeUrlFindings`: checks whether bundled probes in `config.env`
/// still call a loopback URL where the ingress is not published.
pub fn probe_url_findings(raw_config: &str, containers: &[Value]) -> Vec<Finding> {
    let followed = follow_ingress_port(raw_config);
    if followed.moved.is_empty() {
        return Vec::new();
    }
    let settings = Settings::parse(raw_config);
    let one = followed.moved.len() == 1;
    let ingress_there = ingress_runs_where_config_says(containers, &settings);
    let where_list: Vec<String> = followed
        .moved
        .iter()
        .map(|key| format!("{key}={}", settings.get(key).unwrap_or_default()))
        .collect();
    let where_text = listed(&where_list);
    let outcome = if ingress_there {
        if one {
            "It reaches nothing there, so it shows Disconnected and runs no monitor."
        } else {
            "They reach nothing there, so they show Disconnected and run no monitor."
        }
    } else if one {
        "Started with these settings, it would reach nothing there."
    } else {
        "Started with these settings, they would reach nothing there."
    };
    let target_url = followed.url.as_deref().unwrap_or_default();
    let ingress_at = if reads_proxy_protocol(settings.get(PROXY_PROTOCOL_SETTING)) {
        format!(
            "with {PROXY_PROTOCOL_SETTING}=true, the ingress takes this server's own requests at {target_url} alone"
        )
    } else {
        format!("{INGRESS_PORT_SETTING} publishes the ingress at {target_url}")
    };
    let level = if ingress_there {
        Level::Fix
    } else {
        Level::Warn
    };
    let message = format!(
        "The bundled {} OneUptime where the ingress is not ({where_text} in {CONFIG_FILE}): {ingress_at}. {outcome}",
        if one { "probe calls" } else { "probes call" }
    );
    let fix = if ingress_there {
        format!(
            "Run npm run doctor -- --fix to point {} at the ingress, or npm start.",
            if one { "it" } else { "them" }
        )
    } else {
        format!(
            "Run npm start: it publishes the ingress where {INGRESS_PORT_SETTING} says, and points {} at it.",
            if one { "the probe" } else { "the probes" }
        )
    };
    vec![Finding::new(
        "probe-url-not-ingress",
        level,
        message,
        Some(fix),
    )]
}

/// Settings that changed between `before` and `after` (`DoctorFixes.js::changedSettingsOf`).
pub fn changed_settings_of(before: &str, after: &str) -> Vec<(String, String)> {
    let old = Settings::parse(before);
    let new = Settings::parse(after);
    new.keys()
        .iter()
        .filter_map(|key| {
            let value = new.get(key)?;
            (old.get(key) != Some(value)).then(|| (key.clone(), value.to_string()))
        })
        .collect()
}

fn labels_of(container: &Value) -> HashMap<String, String> {
    let mut labels = HashMap::new();
    match container.get("Labels") {
        Some(Value::Object(map)) => {
            for (k, v) in map {
                if let Some(s) = v.as_str() {
                    labels.insert(k.clone(), s.to_string());
                }
            }
        }
        Some(Value::String(raw)) => {
            let mut last: Option<String> = None;
            for part in raw.split(',') {
                if let Some((k, v)) = part.split_once('=') {
                    let valid_key = !k.is_empty()
                        && k.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'));
                    if valid_key {
                        labels.insert(k.to_string(), v.to_string());
                        last = Some(k.to_string());
                        continue;
                    }
                }
                if let Some(ref key) = last {
                    if let Some(val) = labels.get_mut(key) {
                        val.push(',');
                        val.push_str(part);
                    }
                }
            }
        }
        _ => {}
    }
    labels
}

fn relative_if_inside(base: &Path, target: &Path) -> String {
    if let Ok(rel) = target.strip_prefix(base) {
        if !rel.as_os_str().is_empty()
            && !rel.components().any(|c| matches!(c, Component::ParentDir))
        {
            return rel.display().to_string();
        }
    }
    target.display().to_string()
}

/// `-f <file>` Compose args derived from running containers' `config_files` label.
pub fn compose_file_args_of(containers: &[Value], cwd: &Path, env: &Environment) -> Vec<String> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for container in containers {
        if let Some(files) = labels_of(container).get(COMPOSE_FILES_LABEL) {
            if !files.is_empty() {
                *counts.entry(files.clone()).or_insert(0) += 1;
            }
        }
    }
    let Some((most_used, _)) = counts.into_iter().max_by_key(|(_, count)| *count) else {
        return Vec::new();
    };
    let files: Vec<String> = most_used
        .split(',')
        .filter(|s| !s.is_empty())
        .map(|f| relative_if_inside(cwd, Path::new(f)))
        .collect();
    if files.len() == 1
        && files[0] == "docker-compose.yml"
        && env
            .get("COMPOSE_FILE")
            .unwrap_or_default()
            .trim()
            .is_empty()
    {
        return Vec::new();
    }
    let mut args = Vec::new();
    for file in files {
        args.push("-f".to_string());
        args.push(file);
    }
    args
}

fn services_using_of(
    rendered_output: &str,
    changes: &[(String, String)],
    settings: &Settings,
) -> Vec<String> {
    let Ok(rendered) = serde_json::from_str::<Value>(rendered_output) else {
        return Vec::new();
    };
    let Some(services) = rendered.get("services").and_then(Value::as_object) else {
        return Vec::new();
    };
    let changed_keys: Vec<&str> = changes.iter().map(|(k, _)| k.as_str()).collect();
    let is_new = |value: &str| -> bool {
        if value.len() < 8 {
            return false;
        }
        !settings
            .keys()
            .iter()
            .any(|k| !changed_keys.contains(&k.as_str()) && settings.get(k) == Some(value))
    };

    services
        .iter()
        .filter_map(|(service, def)| {
            let names: Vec<String> = match def.get("environment") {
                Some(Value::Array(list)) => list
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.split('=').next().unwrap_or_default().to_string())
                    .collect(),
                Some(Value::Object(map)) => map.keys().cloned().collect(),
                _ => Vec::new(),
            };
            let text = def.to_string();
            let matches = changes.iter().any(|(key, value)| {
                if names.iter().any(|n| n == key) {
                    return true;
                }
                if !is_new(value) {
                    return false;
                }
                let encoded = serde_json::to_string(value).unwrap_or_default();
                let inner = encoded
                    .strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
                    .unwrap_or(&encoded);
                !inner.is_empty() && text.contains(inner)
            });
            matches.then(|| service.clone())
        })
        .collect()
}

fn services_words(services: &[String]) -> String {
    format!(
        "the {} {}",
        listed(services),
        if services.len() == 1 {
            "service"
        } else {
            "services"
        }
    )
}

fn command_line_of(command: &str, args: &[String]) -> String {
    std::iter::once(command)
        .chain(args.iter().map(String::as_str))
        .map(|part| {
            if part
                .chars()
                .any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '$'))
            {
                serde_json::to_string(part).unwrap_or_else(|_| part.to_string())
            } else {
                part.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn fix_failure_reason(result: &Finished) -> String {
    if result.did_time_out() {
        return format!("it took more than {} minutes", FIX_TIMEOUT.as_secs() / 60);
    }
    if let Some(error) = &result.error {
        return error.clone();
    }
    let said: Vec<&str> = result
        .stderr
        .split('\n')
        .chain(result.stdout.split('\n'))
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    said.last().map_or_else(
        || format!("it exited with code {}", result.code()),
        |line| (*line).to_string(),
    )
}

/// An actionable follow-up fix offered by `oneuptime doctor --fix` (`DoctorFixes.js`).
#[derive(Debug, Clone)]
pub enum DoctorFixKind {
    DockerCommand {
        args: Vec<String>,
    },
    ProbeUrl {
        config_path: PathBuf,
        now: DateTime<Utc>,
        recreate_args: Option<Vec<String>>,
        one: bool,
    },
}

/// One fix offered by `--fix`.
#[derive(Debug, Clone)]
pub struct DoctorFix {
    pub words: String,
    pub shown: String,
    pub question: String,
    pub done: String,
    pub failed: String,
    pub kind: DoctorFixKind,
}

/// Inputs for [`fixes_of`].
pub struct FixContext<'a> {
    pub folder: &'a Path,
    pub config_path: &'a Path,
    pub env: &'a Environment,
    pub runner: &'a dyn Runner,
    pub raw_config: &'a str,
    pub now: DateTime<Utc>,
    pub service_names: &'a [String],
    pub containers: &'a [Value],
    pub waiting: &'a [(String, Vec<String>)],
    pub config_changes: &'a [(String, String)],
    pub disk_is_low: bool,
}

impl std::fmt::Debug for FixContext<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FixContext")
            .field("folder", &self.folder)
            .field("config_path", &self.config_path)
            .field("now", &self.now)
            .field("service_names", &self.service_names)
            .field("disk_is_low", &self.disk_is_low)
            .finish_non_exhaustive()
    }
}

fn own_image_filter_args(settings: &Settings) -> Vec<String> {
    let mut args = vec!["--filter".to_string(), "reference=oneuptime/*".to_string()];
    let registry = settings.trimmed("IMAGE_REGISTRY");
    if !registry.is_empty() {
        args.push("--filter".to_string());
        args.push(format!("reference={registry}/oneuptime/*"));
    }
    args
}

/// Computes the ordered list of follow-up fixes `--fix` can offer (`DoctorFixes.js::fixesOf`).
pub fn fixes_of(ctx: &FixContext<'_>) -> Vec<DoctorFix> {
    let file_args = compose_file_args_of(ctx.containers, ctx.folder, ctx.env);
    let exported = ctx.env.exported();
    let run_docker = |args: Vec<String>| -> Finished {
        ctx.runner.run(
            &Command::new("docker", args)
                .envs(&exported)
                .cwd(ctx.folder.to_path_buf())
                .timeout(COMMAND_TIMEOUT),
        )
    };
    let mut fixes = Vec::new();
    let mut recreated: Vec<String> = Vec::new();

    // 1. Recreate services that read settings changed by config.env fixes.
    if !ctx.config_changes.is_empty() {
        let mut config_args = vec!["compose".to_string()];
        config_args.extend(file_args.iter().cloned());
        config_args.extend([
            "config".to_string(),
            "--format".to_string(),
            "json".to_string(),
        ]);
        let rendered = run_docker(config_args);
        if rendered.succeeded() {
            let services: Vec<String> =
                services_using_of(&rendered.stdout, ctx.config_changes, ctx.env.config())
                    .into_iter()
                    .filter(|s| {
                        ctx.service_names.iter().any(|n| n == s)
                            && container_of(ctx.containers, s).is_some()
                    })
                    .collect();
            if !services.is_empty() {
                let one = services.len() == 1;
                let mut up_args = vec!["compose".to_string()];
                up_args.extend(file_args.iter().cloned());
                up_args.extend(["up".to_string(), "-d".to_string(), "--no-deps".to_string()]);
                up_args.extend(services.iter().cloned());
                let shown = command_line_of("docker", &up_args);
                fixes.push(DoctorFix {
                    words: format!(
                        "Recreate {}, which {} what --fix changed in {CONFIG_FILE}, so {} with it",
                        services_words(&services),
                        if one { "uses" } else { "use" },
                        if one { "it runs" } else { "they run" }
                    ),
                    shown,
                    question: if one {
                        "Recreate it?"
                    } else {
                        "Recreate them?"
                    }
                    .to_string(),
                    done: format!("Recreated {}.", services_words(&services)),
                    failed: format!("{} could not be recreated", if one { "It" } else { "They" }),
                    kind: DoctorFixKind::DockerCommand { args: up_args },
                });
                recreated = services;
            }
        }
    }

    // 2. Point bundled probes at ingress and recreate them.
    let followed = follow_ingress_port(ctx.raw_config);
    if !followed.moved.is_empty()
        && ingress_runs_where_config_says(ctx.containers, ctx.env.config())
    {
        let probes: Vec<String> = followed
            .moved
            .iter()
            .filter_map(|k| probe_service_of_url_setting(k))
            .filter(|svc| container_of(ctx.containers, svc).is_some())
            .map(str::to_string)
            .collect();
        let one = followed.moved.len() == 1;
        let url = followed.url.as_deref().unwrap_or_default();
        let settings_words = format!(
            "{} {} {url} in {CONFIG_FILE}",
            listed(&followed.moved),
            if one { "becomes" } else { "become" }
        );
        let recreate_args = if probes.is_empty() {
            None
        } else {
            let mut args = vec!["compose".to_string()];
            args.extend(file_args.iter().cloned());
            args.extend(["up".to_string(), "-d".to_string(), "--no-deps".to_string()]);
            args.extend(probes.iter().cloned());
            Some(args)
        };
        let words = if probes.is_empty() {
            format!(
                "Point the bundled {} at the ingress: {settings_words}",
                if one { "probe" } else { "probes" }
            )
        } else {
            format!(
                "Point the bundled {} at the ingress: {settings_words}, and {} {} recreated with it",
                if one { "probe" } else { "probes" },
                services_words(&probes),
                if probes.len() == 1 { "is" } else { "are" }
            )
        };
        let shown = match &recreate_args {
            Some(args) => format!("{settings_words}, then {}", command_line_of("docker", args)),
            None => settings_words,
        };
        fixes.push(DoctorFix {
            words,
            shown,
            question: if one {
                "Point it there?"
            } else {
                "Point them there?"
            }
            .to_string(),
            done: format!(
                "Pointed the bundled {} at the ingress, at {url}.",
                if one { "probe" } else { "probes" }
            ),
            failed: format!(
                "The bundled {} not pointed at the ingress",
                if one { "probe was" } else { "probes were" }
            ),
            kind: DoctorFixKind::ProbeUrl {
                config_path: ctx.config_path.to_path_buf(),
                now: ctx.now,
                recreate_args,
                one,
            },
        });
    }

    // 3. Start stopped or missing containers (not OOMKilled, not waiting, not already recreated).
    let waiting_names: Vec<&str> = ctx
        .waiting
        .iter()
        .flat_map(|(_, others)| others.iter().map(String::as_str))
        .collect();
    let mut to_start: Vec<String> = Vec::new();
    for service in ctx.service_names {
        if waiting_names.contains(&service.as_str()) || recreated.iter().any(|r| r == service) {
            continue;
        }
        let container = container_of(ctx.containers, service);
        let startable = match container {
            None => true,
            Some(c) => {
                let state = field_str(c, "State").to_ascii_lowercase();
                let oom = match c.get("OOMKilled") {
                    Some(Value::Bool(b)) => *b,
                    Some(Value::String(s)) => s.eq_ignore_ascii_case("true"),
                    _ => false,
                };
                matches!(state.as_str(), "exited" | "created") && !oom
            }
        };
        if startable {
            if !to_start.contains(service) {
                to_start.push(service.clone());
            }
            if let Some((_, waiters)) = ctx.waiting.iter().find(|(s, _)| s == service) {
                for waiter in waiters {
                    if !to_start.contains(waiter) {
                        to_start.push(waiter.clone());
                    }
                }
            }
        }
    }
    if !to_start.is_empty() {
        let one = to_start.len() == 1;
        let with_container = to_start
            .iter()
            .filter(|s| container_of(ctx.containers, s).is_some())
            .count();
        let why = if with_container == to_start.len() {
            if one {
                "which is stopped"
            } else {
                "which are stopped"
            }
        } else if with_container == 0 {
            if one {
                "which has no container"
            } else {
                "which have no container"
            }
        } else {
            "which are stopped or have no container"
        };
        let mut up_args = vec!["compose".to_string()];
        up_args.extend(file_args.iter().cloned());
        up_args.extend([
            "up".to_string(),
            "-d".to_string(),
            "--no-recreate".to_string(),
        ]);
        up_args.extend(to_start.iter().cloned());
        let shown = command_line_of("docker", &up_args);
        fixes.push(DoctorFix {
            words: format!("Start {}, {why}", services_words(&to_start)),
            shown,
            question: if one { "Start it?" } else { "Start them?" }.to_string(),
            done: format!("Started {}.", services_words(&to_start)),
            failed: format!("{} could not be started", if one { "It" } else { "They" }),
            kind: DoctorFixKind::DockerCommand { args: up_args },
        });
    }

    // 4. Remove unused old OneUptime images when disk is low.
    if ctx.disk_is_low {
        let mut ls_args = vec!["image".to_string(), "ls".to_string()];
        ls_args.extend(own_image_filter_args(ctx.env.config()));
        ls_args.extend([
            "--format".to_string(),
            "{{.ID}} {{.Repository}}:{{.Tag}}".to_string(),
        ]);
        let images = run_docker(ls_args);
        let used = run_docker(vec![
            "ps".to_string(),
            "--all".to_string(),
            "--format".to_string(),
            "{{.Image}}".to_string(),
        ]);
        if images.succeeded() && used.succeeded() {
            let app_tag = {
                let t = ctx.env.config().trimmed("APP_TAG");
                if t.is_empty() {
                    "release".to_string()
                } else {
                    t
                }
            };
            let in_use: Vec<String> = used
                .stdout
                .split('\n')
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(|img| img.strip_prefix("sha256:").unwrap_or(img).to_string())
                .collect();
            let listed_images: Vec<(String, String, String)> = images
                .stdout
                .split('\n')
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(|line| {
                    let mut parts = line.split_whitespace();
                    let id = parts
                        .next()
                        .unwrap_or_default()
                        .strip_prefix("sha256:")
                        .unwrap_or_default()
                        .to_string();
                    let reference = parts.next().unwrap_or_default().to_string();
                    let tag = reference
                        .rsplit_once(':')
                        .map_or("", |(_, t)| t)
                        .to_string();
                    (id, reference, tag)
                })
                .collect();
            let used_ids: Vec<String> = listed_images
                .iter()
                .filter(|(id, reference, tag)| {
                    tag == &app_tag
                        || in_use.iter().any(|name| {
                            name == reference
                                || (name.len() >= 12
                                    && (id.starts_with(name.as_str())
                                        || name.starts_with(id.as_str())))
                        })
                })
                .map(|(id, _, _)| id.clone())
                .collect();
            let mut old: Vec<String> = Vec::new();
            for (id, reference, tag) in &listed_images {
                let name = if tag == "<none>" { id } else { reference };
                if !id.is_empty() && !used_ids.contains(id) && !old.contains(name) {
                    old.push(name.clone());
                }
            }
            if !old.is_empty() {
                let one = old.len() == 1;
                let mut rm_args = vec!["image".to_string(), "rm".to_string()];
                rm_args.extend(old.iter().cloned());
                let shown = command_line_of("docker", &rm_args);
                let count_words = if one {
                    "image".to_string()
                } else {
                    format!("{} images", old.len())
                };
                fixes.push(DoctorFix {
                    words: format!(
                        "Remove the {count_words} of earlier OneUptime versions that no container uses, to free up disk"
                    ),
                    shown,
                    question: if one { "Remove it?" } else { "Remove them?" }.to_string(),
                    done: format!("Removed the {count_words} of earlier OneUptime versions."),
                    failed: "Not every image was removed".to_string(),
                    kind: DoctorFixKind::DockerCommand { args: rm_args },
                });
            }
        }
    }

    fixes
}

fn is_yes(answer: &str) -> bool {
    let lower = answer.trim().to_ascii_lowercase();
    lower == "y" || lower == "yes"
}

/// Presents each fix, asks unless `yes`, runs it on yes, and logs each outcome
/// (`DoctorFixes.js::makeFixes`). Returns how many fixes were applied.
#[allow(clippy::too_many_arguments)]
pub fn make_fixes(
    fixes: &[DoctorFix],
    yes: bool,
    interactive: bool,
    runner: &dyn Runner,
    folder: &Path,
    env: &Environment,
    console: &mut Console<'_>,
    said: &mut Vec<String>,
) -> usize {
    if fixes.is_empty() {
        return 0;
    }
    let mut emit = |line: String| {
        said.push(line);
    };
    let mut made = 0usize;
    let mut unasked = 0usize;
    let exported = env.exported();

    emit(String::new());
    emit(if yes {
        "What --fix makes now, as --yes says:".to_string()
    } else {
        "What --fix can make now, each only when you say yes:".to_string()
    });

    for fix in fixes {
        emit(format!("  {}:", fix.words));
        emit(format!("      {}", fix.shown));
        if !yes {
            if !interactive {
                unasked += 1;
                continue;
            }
            match console.ask(&format!("  {} [y/N] ", fix.question)) {
                Some(answer) => {
                    if !is_yes(&answer) {
                        emit(format!("  {NOTE} Left as it is."));
                        continue;
                    }
                }
                None => {
                    unasked += 1;
                    continue;
                }
            }
        }

        let outcome: Result<(), String> = match &fix.kind {
            DoctorFixKind::DockerCommand { args } => {
                let res = runner.run(
                    &Command::new("docker", args.clone())
                        .envs(&exported)
                        .cwd(folder.to_path_buf())
                        .timeout(FIX_TIMEOUT),
                );
                if res.succeeded() {
                    Ok(())
                } else {
                    Err(fix_failure_reason(&res))
                }
            }
            DoctorFixKind::ProbeUrl {
                config_path,
                now,
                recreate_args,
                one,
            } => {
                let write_res = fs::read_to_string(config_path)
                    .map_err(|e| e.to_string())
                    .and_then(|current| {
                        let moved = follow_ingress_port(&current);
                        if !moved.moved.is_empty() {
                            rewrite_config(config_path, &moved.contents, *now)
                                .map(|_| ())
                                .map_err(|e| e.to_string())
                        } else {
                            Ok(())
                        }
                    });
                match write_res {
                    Err(reason) => Err(reason),
                    Ok(()) => match recreate_args {
                        None => Ok(()),
                        Some(args) => {
                            let res = runner.run(
                                &Command::new("docker", args.clone())
                                    .envs(&exported)
                                    .cwd(folder.to_path_buf())
                                    .timeout(FIX_TIMEOUT),
                            );
                            if res.succeeded() {
                                Ok(())
                            } else {
                                Err(format!(
                                    "{CONFIG_FILE} points {} at the ingress, but {}",
                                    if *one { "it" } else { "them" },
                                    fix_failure_reason(&res)
                                ))
                            }
                        }
                    },
                }
            }
        };

        match outcome {
            Ok(()) => {
                made += 1;
                emit(format!("  {OK} {}", fix.done));
            }
            Err(reason) => {
                emit(format!("  {STOP} {}: {reason}.", fix.failed));
            }
        }
    }

    if unasked > 0 {
        emit(
            "No one can answer here, so none was made: run npm run doctor -- --fix --yes to make them."
                .to_string(),
        );
    }
    if made > 0 {
        emit("Run npm run doctor again to see what is left.".to_string());
    }
    made
}
