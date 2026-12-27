//! The ingress's certificate sidecar (`oneuptime-ingress`): what the Node
//! sidecar of `oneuptime/nginx` does (`packages/Nginx`), beside nginx.
//!
//! nginx serves every TLS certificate from files: the primary host's from
//! `ServerCerts`, and each custom domain's (a status page's, a dashboard's or
//! a form's) from `StatusPageCerts`, chosen by the TLS server name. The
//! sidecar copies them there, and answers the container's liveness and
//! readiness checks on `PORT`. It copies them in one of two ways (#12140),
//! as run.sh starts it:
//!   - from the app ([`from_app`], `CertificateFetch.js`): it asks the app
//!     for them with the cluster key, and exits with
//!     [`FALL_BACK_EXIT_STATUS`] when it cannot ask the app;
//!   - from the database ([`from_database`], `Index.ts` and its jobs): it
//!     reads them from PostgreSQL itself, for as long as the container runs.
//!
//! Your own certificate for HOST ([`host_certificate`], `HostCertificate.js`)
//! is copied from its files in either way, and once by run.sh before nginx
//! starts.
//!
//! What it logs, its jobs' runs and its process's metrics are sent over OTLP
//! when the settings name where (`own_telemetry`).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_runtime::printing::print;
use ou_runtime::LogStream;
#[cfg(any(test, feature = "testkit"))]
use parking_lot::Mutex;
#[cfg(any(test, feature = "testkit"))]
use std::sync::Arc;
use tokio::time::Instant;

pub mod cli;
pub mod files;
pub mod from_app;
pub mod from_database;
pub mod host_certificate;
pub mod nginx;
mod own_telemetry;
pub mod readiness;
pub mod status;

/// The environment, as the sidecar reads it.
pub type Env = BTreeMap<String, String>;

/// This process's environment.
pub fn process_env() -> Env {
    std::env::vars_os()
        .map(|(key, value)| {
            (
                key.to_string_lossy().into_owned(),
                value.to_string_lossy().into_owned(),
            )
        })
        .collect()
}

/// run.sh starts the sidecar that copies the certificates from the database
/// when the one that asks the app exits with it.
pub const FALL_BACK_EXIT_STATUS: i32 = 78;

/// The status server's port when `PORT` names none.
pub const DEFAULT_STATUS_PORT: u16 = 7851;

/// Until a set's first copy is done, a failed copy is tried again this soon.
pub const FIRST_COPY_RETRY: Duration = Duration::from_secs(15);

/// Readiness stops waiting for the first copies this long after the first
/// copy began, and says so.
pub const FIRST_COPY_GRACE: Duration = Duration::from_secs(5 * 60);

/// How often the primary host's certificate is copied.
pub const PRIMARY_HOST_EVERY: Duration = Duration::from_secs(60);

/// How often the custom domains' certificates are copied: every fifteen
/// minutes, every minute in development (`ENVIRONMENT=development`).
pub fn custom_domains_every(env: &Env) -> Duration {
    let minutes = if env.get("ENVIRONMENT").map(String::as_str) == Some("development") {
        1
    } else {
        15
    };
    Duration::from_secs(minutes * 60)
}

/// Where the sidecar writes and what it runs, as the container has them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    /// nginx's certificates' folder.
    pub certificates_directory: PathBuf,
    /// nginx's rendered configuration.
    pub default_conf_path: PathBuf,
    /// The script that renders it.
    pub envsubst_script: PathBuf,
    /// nginx's log folder.
    pub log_directory: PathBuf,
    /// nginx itself.
    pub nginx: PathBuf,
    /// nginx's main configuration (`NGINX_CONF_PATH`).
    pub nginx_conf_path: PathBuf,
    /// nginx's master process's PID file (`NGINX_PID_FILE`).
    pub pid_file: PathBuf,
    /// The users, for the private keys' owner.
    pub passwd: PathBuf,
}

impl Paths {
    /// The container's paths, `NGINX_CONF_PATH` and `NGINX_PID_FILE` as
    /// `env` sets them.
    pub fn of_container(env: &Env) -> Self {
        let set = |key: &str, default: &str| {
            PathBuf::from(
                env.get(key)
                    .filter(|value| !value.is_empty())
                    .map_or(default, String::as_str),
            )
        };
        Self {
            certificates_directory: PathBuf::from("/etc/nginx/certs"),
            default_conf_path: PathBuf::from("/etc/nginx/conf.d/default.conf"),
            envsubst_script: PathBuf::from("/etc/nginx/envsubst-on-templates.sh"),
            log_directory: PathBuf::from("/var/log/nginx"),
            nginx: PathBuf::from("nginx"),
            nginx_conf_path: set("NGINX_CONF_PATH", "/etc/nginx/nginx.conf"),
            pid_file: set("NGINX_PID_FILE", "/var/run/nginx.pid"),
            passwd: PathBuf::from("/etc/passwd"),
        }
    }
}

/// The time, and waiting: the system's, or a test's.
#[async_trait]
pub trait Clock: Send + Sync + std::fmt::Debug {
    /// Now, for intervals and the readiness grace.
    fn now(&self) -> Instant;

    /// Now, as the wall clock has it: for a certificate's dates and the
    /// jobs' schedules.
    fn wall(&self) -> DateTime<Utc>;

    /// Waits `duration`.
    async fn sleep(&self, duration: Duration);
}

/// The system's clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

#[async_trait]
impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn wall(&self) -> DateTime<Utc> {
        Utc::now()
    }

    async fn sleep(&self, duration: Duration) {
        tokio::time::sleep(duration).await;
    }
}

/// How much a line of the log says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    /// What helps follow each step.
    Debug,
    /// What happened.
    Info,
    /// What may need looking at.
    Warn,
    /// What failed.
    Error,
}

/// Where the sidecar's lines go.
pub trait Log: Send + Sync + std::fmt::Debug {
    /// Says `message` at `level`.
    fn say(&self, level: LogLevel, message: &str);

    /// Whether lines at `level` are written: all, unless its settings leave
    /// some out.
    fn says(&self, _level: LogLevel) -> bool {
        true
    }
}

/// The container's log as `CertificateFetch.js` wrote it: `[ingress]
/// <message>`, on standard output for debug and info lines and on standard
/// error for the others.
#[derive(Debug, Clone, Copy, Default)]
pub struct ConsoleLog;

impl Log for ConsoleLog {
    fn say(&self, level: LogLevel, message: &str) {
        print(stream_of(level), &format!("[ingress] {message}"));
    }
}

/// Where a line at `level` is printed.
fn stream_of(level: LogLevel) -> LogStream {
    match level {
        LogLevel::Debug | LogLevel::Info => LogStream::Stdout,
        LogLevel::Warn | LogLevel::Error => LogStream::Stderr,
    }
}

/// The container's log as the database sidecar writes it, through Common's
/// logger: `<time> <LEVEL> <message>`, or one JSON object a line when
/// `LOG_FORMAT` is `json`; lines below `LOG_LEVEL` are not said, and none at
/// `OFF`. Debug and info lines go to standard output, the others to
/// standard error.
#[derive(Debug, Clone, Copy)]
pub struct ServiceLog {
    least: Option<LogLevel>,
    json: bool,
}

impl ServiceLog {
    /// The log `LOG_LEVEL` and `LOG_FORMAT` ask for, as Common's logger
    /// reads them: a level it does not know is INFO.
    pub fn from_env(env: &Env) -> Self {
        let level = env
            .get("LOG_LEVEL")
            .map(|level| ou_admin::text::js_trim(level).to_uppercase());
        let least = match level.as_deref() {
            Some("OFF") => None,
            Some("DEBUG") => Some(LogLevel::Debug),
            Some("WARN" | "WARNING") => Some(LogLevel::Warn),
            Some("ERROR") => Some(LogLevel::Error),
            _ => Some(LogLevel::Info),
        };
        let json = env
            .get("LOG_FORMAT")
            .is_some_and(|format| ou_admin::text::js_trim(format).to_lowercase() == "json");
        Self { least, json }
    }

    /// The line `message` is written as at `time`, or `None` when it is not
    /// written.
    pub fn line(&self, level: LogLevel, message: &str, time: DateTime<Utc>) -> Option<String> {
        if !self.says(level) {
            return None;
        }
        let level = match level {
            LogLevel::Debug => "DEBUG",
            LogLevel::Info => "INFO",
            LogLevel::Warn => "WARN",
            LogLevel::Error => "ERROR",
        };
        let time = time.to_rfc3339_opts(SecondsFormat::Millis, true);
        Some(if self.json {
            serde_json::json!({
                "time": time,
                "level": level,
                "service": "ingress",
                "message": message,
            })
            .to_string()
        } else {
            format!("{time} {level} {message}")
        })
    }
}

impl Log for ServiceLog {
    fn say(&self, level: LogLevel, message: &str) {
        let Some(line) = self.line(level, message, Utc::now()) else {
            return;
        };
        print(stream_of(level), &line);
    }

    fn says(&self, level: LogLevel) -> bool {
        self.least.is_some_and(|least| level >= least)
    }
}

/// A log kept in memory, for tests.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Clone, Default)]
pub struct MemoryLog {
    lines: Arc<Mutex<Vec<(LogLevel, String)>>>,
}

#[cfg(any(test, feature = "testkit"))]
impl MemoryLog {
    /// An empty log.
    pub fn new() -> Self {
        Self::default()
    }

    /// The lines said so far.
    pub fn lines(&self) -> Vec<(LogLevel, String)> {
        self.lines.lock().clone()
    }

    /// The lines said so far at `level`.
    pub fn at(&self, level: LogLevel) -> Vec<String> {
        self.lines
            .lock()
            .iter()
            .filter(|(said, _)| *said == level)
            .map(|(_, line)| line.clone())
            .collect()
    }
}

#[cfg(any(test, feature = "testkit"))]
impl Log for MemoryLog {
    fn say(&self, level: LogLevel, message: &str) {
        self.lines.lock().push((level, message.to_string()));
    }
}
