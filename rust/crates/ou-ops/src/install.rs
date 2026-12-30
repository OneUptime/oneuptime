//! A Docker Compose install as backup.sh and restore.sh see it: its folder,
//! and config.env's settings over the environment's, as
//! Scripts/Install/WithConfig.sh exports them.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};

use serde_json::Value;

use crate::compose::{compose, words};
use crate::dumps::{clean_version, package_version};
use crate::http::{ask, Request};
use crate::ingress::ingress_of;
use crate::postgres::PgTarget;
use crate::runner::{Command, Runner};
use crate::settings::{Environment, Settings};
use crate::CONFIG_FILE;

/// The services of the install that are not OneUptime itself: its datastores and the scanner of
/// uploaded files.
const DATASTORES: [&str; 4] = ["postgres", "valkey", "clickhouse", "clamav"];

/// The OCI label every OneUptime container image carries.
pub const VERSION_LABEL: &str = "org.opencontainers.image.version";

/// What a command runs with: commands, the time, the environment, waiting.
pub struct Context<'a> {
    /// Runs docker and PostgreSQL's tools.
    pub runner: &'a dyn Runner,
    /// Now, for names and ages.
    pub now: DateTime<Utc>,
    /// The process's environment, which config.env's settings override.
    pub process: HashMap<String, String>,
    /// Waits between two tries.
    pub pause: &'a dyn Fn(Duration),
}

impl std::fmt::Debug for Context<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Context")
            .field("now", &self.now)
            .finish_non_exhaustive()
    }
}

impl Context<'static> {
    /// This server's: its processes, clock and environment.
    pub fn of_this_server() -> Self {
        Self {
            runner: &crate::runner::SystemRunner,
            now: Utc::now(),
            process: std::env::vars().collect(),
            pause: &std::thread::sleep,
        }
    }
}

/// The install a command runs on.
#[derive(Debug, Clone)]
pub struct Install {
    /// Its folder, where config.env is.
    pub folder: PathBuf,
    /// config.env's settings over the environment's.
    pub env: Environment,
}

impl Install {
    /// The install in `folder`; a folder without config.env has the environment's settings.
    pub fn load(folder: &Path, process: HashMap<String, String>) -> Self {
        let folder = std::path::absolute(folder).unwrap_or(folder.to_path_buf());
        let config = fs::read_to_string(folder.join(CONFIG_FILE)).unwrap_or_default();
        Self {
            env: Environment::new(Settings::parse(&config), process),
            folder,
        }
    }

    /// `resolve_backup_directory`: a folder setting, from the install's folder.
    pub fn directory(&self, value: &str) -> PathBuf {
        let value = if value.is_empty() { "./Backups" } else { value };
        if value == "/Backups" && !Path::new("/Backups").is_dir() {
            return self.folder.join("Backups");
        }
        match value.strip_prefix("./") {
            _ if value.starts_with('/') => PathBuf::from(value),
            Some(rest) => self.folder.join(rest),
            None => self.folder.join(value),
        }
    }

    /// `restore_running_services`: OneUptime's running services, not its datastores.
    pub fn running_services(&self, runner: &dyn Runner) -> Vec<String> {
        let said = runner.run(&compose(
            &self.folder,
            &self.env,
            &words(&["ps", "--services", "--status", "running"]),
        ));
        let listed = if said.succeeded() {
            said.stdout
        } else {
            String::new()
        };
        listed
            .split_whitespace()
            .filter(|service| !DATASTORES.contains(service))
            .map(str::to_string)
            .collect()
    }

    /// `backup_dumps_installed_version`: what the app container's `docker inspect`
    /// (`Config.Env` `APP_VERSION` or `org.opencontainers.image.version` label) says,
    /// else `.oneuptime/running-version`, else `package.json`.
    pub fn installed_version(&self, runner: &dyn Runner) -> String {
        if let Some(version) = self.inspect_app_container_version(runner).version {
            let cleaned = clean_version(&version);
            if !cleaned.is_empty() {
                return cleaned;
            }
        }
        if let Ok(recorded) = fs::read_to_string(self.folder.join(".oneuptime/running-version")) {
            let cleaned = clean_version(&recorded);
            if !cleaned.is_empty() {
                return cleaned;
            }
        }
        let package = fs::read_to_string(self.folder.join("package.json")).unwrap_or_default();
        clean_version(&package_version(&package).unwrap_or_default())
    }

    /// `RunningVersion.js::readRunningVersion`: detects the release that runs
    /// here without reading `package.json`, in exact priority order:
    /// 1. App container metadata via `docker inspect` (`APP_VERSION` env or
    ///    `org.opencontainers.image.version` label; running containers first,
    ///    then stopped containers).
    /// 2. `GET /version` at this server's local ingress.
    /// 3. `.oneuptime/running-version`.
    pub async fn running_version(&self, runner: &dyn Runner) -> RunningVersionResult {
        let found = self.inspect_app_container_version(runner);
        if let Some(version) = found.version {
            return RunningVersionResult {
                version: Some(version),
                source: Some(RunningVersionSource::Container),
                answered: found.answered,
                containers: found.containers,
            };
        }

        if let Some(version) = self.server_version().await {
            return RunningVersionResult {
                version: Some(version),
                source: Some(RunningVersionSource::Server),
                answered: found.answered,
                containers: found.containers,
            };
        }

        if let Some(version) = recorded_running_version(&self.folder) {
            return RunningVersionResult {
                version: Some(version),
                source: Some(RunningVersionSource::Recorded),
                answered: found.answered,
                containers: found.containers,
            };
        }

        RunningVersionResult {
            version: None,
            source: None,
            answered: found.answered,
            containers: found.containers,
        }
    }

    /// `RunningVersion.js::serverVersion`: asks `GET /version` at the local ingress.
    pub async fn server_version(&self) -> Option<String> {
        let ingress = ingress_of(self.env.config());
        let req = Request {
            method: reqwest::Method::GET,
            url: format!("{}/version", ingress.url),
            host: ingress.host,
            headers: Vec::new(),
            body: None,
            limit: 64 * 1024,
            timeout: Duration::from_secs(3),
            ca: None,
        };
        let answer = ask(&req).await.ok()?;
        if answer.status != 200 {
            return None;
        }
        let version = answer
            .json
            .as_ref()
            .and_then(|json| json.get("version"))
            .and_then(Value::as_str)?;
        parse_release_version(version)
    }

    /// Inspects app containers for this Compose install via `docker inspect`
    /// (`Config.Env` `APP_VERSION` and `Config.Labels["org.opencontainers.image.version"]`),
    /// working on distroless Rust images (which have no `printenv`) as well as stopped containers.
    pub fn inspect_app_container_version(&self, runner: &dyn Runner) -> ContainerVersionResult {
        let listed = runner.run(&compose(
            &self.folder,
            &self.env,
            &words(&["ps", "--all", "--quiet", "app"]),
        ));
        let mut answered = listed.succeeded();
        let mut ids = if answered {
            container_ids_of(&listed.stdout)
        } else {
            Vec::new()
        };

        if ids.is_empty() {
            let labelled = runner.run(&Command::new(
                "docker",
                words(&[
                    "ps",
                    "--all",
                    "--quiet",
                    "--filter",
                    &format!(
                        "label=com.docker.compose.project.working_dir={}",
                        self.folder.display()
                    ),
                    "--filter",
                    "label=com.docker.compose.service=app",
                ]),
            ));
            if labelled.succeeded() {
                answered = true;
                ids = container_ids_of(&labelled.stdout);
            }
        }

        if ids.is_empty() {
            return ContainerVersionResult {
                answered,
                containers: 0,
                version: None,
            };
        }

        let mut inspect_args = Vec::with_capacity(1 + ids.len());
        inspect_args.push("inspect".to_string());
        inspect_args.extend(ids.iter().cloned());
        let inspected = runner.run(&Command::new("docker", inspect_args));
        let containers: Vec<Value> = if inspected.succeeded() {
            serde_json::from_str::<Vec<Value>>(&inspected.stdout).unwrap_or_default()
        } else {
            Vec::new()
        };
        if containers.is_empty() {
            return ContainerVersionResult {
                answered,
                containers: ids.len(),
                version: None,
            };
        }

        let running: Vec<&Value> = containers
            .iter()
            .filter(|c| {
                c.get("State")
                    .and_then(|s| s.get("Running"))
                    .and_then(Value::as_bool)
                    == Some(true)
            })
            .collect();
        let pool: Vec<&Value> = if running.is_empty() {
            containers.iter().collect()
        } else {
            running
        };

        let mut versions: Vec<String> = pool
            .into_iter()
            .filter_map(version_of_inspected_container)
            .collect();
        versions.sort_by(|a, b| compare_semver_strings(a, b));

        ContainerVersionResult {
            answered: true,
            containers: containers.len(),
            version: versions.into_iter().next(),
        }
    }

    /// Reads `DATABASE_PASSWORD` from `DATABASE_PASSWORD_FILE` when set and readable, falling
    /// back to `DATABASE_PASSWORD`.
    pub fn database_password(&self) -> String {
        let file_path = self.env.or("DATABASE_PASSWORD_FILE", "");
        let file_path = file_path.trim();
        if !file_path.is_empty() {
            if let Ok(contents) = fs::read_to_string(file_path) {
                let trimmed = contents.trim();
                if !trimmed.is_empty() {
                    return trimmed.to_string();
                }
            }
        }
        self.env.or("DATABASE_PASSWORD", "")
    }

    /// A password setting, or DATABASE_PASSWORD (including DATABASE_PASSWORD_FILE) when it is
    /// empty or names it.
    pub fn password(&self, name: &str) -> String {
        match self.env.get(name).unwrap_or_default() {
            "" | "${DATABASE_PASSWORD}" | "$DATABASE_PASSWORD" => self.database_password(),
            password => password.to_string(),
        }
    }

    /// The database `DATABASE_<kind>_*` names (`BACKUP` or `RESTORE`).
    pub fn target(&self, kind: &str, default_host: &str) -> PgTarget {
        let setting = |name: &str| format!("DATABASE_{kind}_{name}");
        PgTarget {
            host: self.env.or(&setting("HOST"), default_host),
            port: self.env.or(
                &setting("PORT"),
                &self.env.or("DATABASE_PUBLISHED_PORT", "5400"),
            ),
            name: self.env.or(&setting("NAME"), "oneuptimedb"),
            user: self.env.or(&setting("USERNAME"), "postgres"),
            password: self.password(&setting("PASSWORD")),
        }
    }
}

/// Where [`Install::running_version`] learned the running release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunningVersionSource {
    /// App container (`APP_VERSION` env or `org.opencontainers.image.version` label).
    Container,
    /// `GET /version` at this server's local ingress.
    Server,
    /// `.oneuptime/running-version`.
    Recorded,
}

impl RunningVersionSource {
    /// Human-readable source description (`RunningVersion.js::SOURCES`).
    pub fn label(self) -> &'static str {
        match self {
            Self::Container => "the app container",
            Self::Server => "OneUptime's /version",
            Self::Recorded => ".oneuptime/running-version",
        }
    }
}

/// Result of [`Install::running_version`] (`RunningVersion.js::readRunningVersion`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningVersionResult {
    /// Detected release version (e.g. `18.7.0`), or `None`.
    pub version: Option<String>,
    /// Which source produced `version`.
    pub source: Option<RunningVersionSource>,
    /// Whether Docker answered the container query.
    pub answered: bool,
    /// Number of app containers found.
    pub containers: usize,
}

/// Reads `.oneuptime/running-version`, parsing as a release version.
pub fn recorded_running_version(folder: &Path) -> Option<String> {
    fs::read_to_string(folder.join(".oneuptime/running-version"))
        .ok()
        .and_then(|raw| parse_release_version(&raw))
}

/// Outcome of inspecting app containers for their running OneUptime release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerVersionResult {
    /// Whether Docker answered.
    pub answered: bool,
    /// Number of app containers found.
    pub containers: usize,
    /// Oldest release version found among running (else stopped) app containers.
    pub version: Option<String>,
}

/// Parses 12..=64-character hex Docker container IDs from `docker ps -q` output.
pub fn container_ids_of(output: &str) -> Vec<String> {
    output
        .lines()
        .map(str::trim)
        .filter(|line| {
            (12..=64).contains(&line.len()) && line.bytes().all(|b| b.is_ascii_hexdigit())
        })
        .map(str::to_string)
        .collect()
}

/// Parses a OneUptime release version string (`18.3.0`, `v18.3.0`,
/// `enterprise-18.3.0`, `18.3.0-rc.1`), stripping edition prefix and leading `v`.
/// Returns `None` for floating tags (`release`, `unknown`, empty, major == 0).
pub fn parse_release_version(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let stripped = trimmed.strip_prefix("enterprise-").unwrap_or(trimmed);
    let stripped = stripped
        .strip_prefix('v')
        .or_else(|| stripped.strip_prefix('V'))
        .unwrap_or(stripped);
    let core = stripped.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major: u64 = parts.next()?.parse().ok()?;
    let _minor: u64 = parts.next()?.parse().ok()?;
    let _patch: u64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || major == 0 {
        return None;
    }
    if let Some(suffix) = stripped.strip_prefix(core) {
        if !suffix.is_empty()
            && !suffix[1..]
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        {
            return None;
        }
    }
    Some(stripped.to_string())
}

/// Compares two release versions by `(major, minor, patch)`.
pub fn compare_semver_strings(a: &str, b: &str) -> std::cmp::Ordering {
    let nums = |v: &str| -> (u64, u64, u64) {
        let core = v.split(['-', '+']).next().unwrap_or("");
        let mut p = core.split('.');
        let major = p.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        let minor = p.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        let patch = p.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        (major, minor, patch)
    };
    nums(a).cmp(&nums(b))
}

/// Extracts a container's OneUptime release version from `docker inspect` JSON:
/// `Config.Env`'s `APP_VERSION=...` first, else `Config.Labels["org.opencontainers.image.version"]`.
pub fn version_of_inspected_container(container: &Value) -> Option<String> {
    let config = container.get("Config")?;
    if let Some(env_list) = config.get("Env").and_then(Value::as_array) {
        for entry in env_list {
            if let Some(raw) = entry.as_str().and_then(|s| s.strip_prefix("APP_VERSION=")) {
                if let Some(version) = parse_release_version(raw) {
                    return Some(version);
                }
            }
        }
    }
    config
        .get("Labels")
        .and_then(|labels| labels.get(VERSION_LABEL))
        .and_then(Value::as_str)
        .and_then(parse_release_version)
}
