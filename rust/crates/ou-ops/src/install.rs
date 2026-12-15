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
use crate::postgres::PgTarget;
use crate::runner::{Command, Runner};
use crate::settings::{Environment, Settings};
use crate::CONFIG_FILE;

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

    /// A password setting, or DATABASE_PASSWORD when it is empty or names it.
    pub fn password(&self, name: &str) -> String {
        match self.env.get(name).unwrap_or_default() {
            "" | "${DATABASE_PASSWORD}" | "$DATABASE_PASSWORD" => {
                self.env.or("DATABASE_PASSWORD", "")
            }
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
    let stripped = trimmed
        .strip_prefix("enterprise-")
        .unwrap_or(trimmed);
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
