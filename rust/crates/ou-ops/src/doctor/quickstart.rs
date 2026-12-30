//! `oneuptime doctor --quickstart`: native Rust quickstart doctor for
//! `compose.quickstart.yml` (`Scripts/Install/QuickstartDoctor.js`, #12818).
//!
//! Runs inside the distroless Rust `oneuptime/app` container (no Node.js, no
//! shell) on the quickstart's Compose network:
//!
//! ```text
//! docker compose -f compose.quickstart.yml run --rm doctor
//! ```
//!
//! Checks PostgreSQL, ClickHouse, Valkey when `.env` names one, the app's
//! `/status/ready`, and
//! OneUptime's own `POST /api/admin/health/doctor` using the cluster key from
//! `/run/oneuptime-secrets/ONEUPTIME_SECRET` (read-only volume written by
//! `init-secrets`), plus the project's containers when the operator mounts the
//! Docker socket read-only. Prints findings worst first, `--json`
//! (`DoctorReport.schema.json`), `--quiet`, `--exit-zero`, and `--help`, with
//! the exact exit codes of `QuickstartDoctor.js` (0 ok, 1 fix, 2 invalid option).

use std::fmt;
use std::io::ErrorKind;
use std::net::SocketAddr;
#[cfg(unix)]
use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use ou_http_kit::cluster_key::{
    encode_cluster_key_header_value, is_shipped_secret_value, CLUSTER_KEY_HEADER,
};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::lookup_host;

use super::finding::{
    quiet_lines_of, report_finding_of, summary_of, Finding, Level, Report, Target,
};
use super::server::{
    products_findings_with_words, server_findings_with_words, skipped_of, ServerWords,
};
use super::{DOCTOR_PATH, READY_PATH};
use crate::console::Console;
use crate::http::{ask, code_of, exchange, io_code_of, Asked, NoAnswer, Request};

/// The quickstart's own Compose invocation.
pub const COMPOSE: &str = "docker compose -f compose.quickstart.yml";
/// How an operator runs this doctor.
pub const DOCTOR_COMMAND: &str = "docker compose -f compose.quickstart.yml run --rm doctor";
/// How an operator hands this doctor the Docker socket read-only.
pub const WITH_SOCKET_COMMAND: &str = "docker compose -f compose.quickstart.yml run --rm -u root -v /var/run/docker.sock:/var/run/docker.sock:ro doctor";
/// Where `init-secrets` writes the installation's keys.
pub const DEFAULT_SECRETS_FOLDER: &str = "/run/oneuptime-secrets";
/// Where the Docker socket is mounted when handed over.
pub const DEFAULT_DOCKER_SOCKET: &str = "/var/run/docker.sock";
/// How long a datastore, the app readiness probe, or Docker gets to answer.
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the app gets to answer its own doctor endpoint.
pub const SERVER_TIMEOUT: Duration = Duration::from_secs(20);
/// The Docker Compose installation guide.
pub const DOCS_URL: &str = "https://oneuptime.com/docs/installation/docker-compose";

const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
const MAX_UNIX_HEADER_OVERHEAD: usize = 64 * 1024;
const OPTIONS: &[&str] = &["--json", "--quiet", "--exit-zero", "--help", "-h"];
const LEVEL_ORDER: [Level; 4] = [Level::Fix, Level::Warn, Level::Note, Level::Ok];

/// A host and port reachable on the quickstart network (or externally via `.env`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    /// Hostname or IP address.
    pub host: String,
    /// TCP port.
    pub port: u16,
}

impl Endpoint {
    fn where_at(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

/// The three datastores the quickstart doctor checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Datastores {
    /// PostgreSQL endpoint.
    pub postgres: Endpoint,
    /// Valkey endpoint; none when OneUptime keeps its cache itself.
    pub valkey: Option<Endpoint>,
    /// ClickHouse HTTP endpoint.
    pub clickhouse: Endpoint,
}

/// Why a TCP, HTTP, or Unix-socket probe got no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeError {
    /// Node-style error code (`ENOTFOUND`, `ECONNREFUSED`, `ETIMEDOUT`, `EACCES`, …).
    pub code: Option<String>,
    /// Human-readable message fallback when `code` has no dedicated wording.
    pub message: String,
}

impl fmt::Display for ProbeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.code {
            Some(code) => write!(f, "{code}: {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for ProbeError {}

impl ProbeError {
    /// Error with a known Node-style error code.
    pub fn with_code(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: Some(code.into()),
            message: message.into(),
        }
    }

    /// Error with only a message.
    pub fn message_only(message: impl Into<String>) -> Self {
        Self {
            code: None,
            message: message.into(),
        }
    }
}

/// A minimal HTTP response (status code and body).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpAnswer {
    /// HTTP status code.
    pub status: u16,
    /// Response body (bounded to 4 MiB).
    pub body: String,
}

/// Outcomes of probing PostgreSQL, Valkey, and ClickHouse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatastoreAnswers {
    /// PostgreSQL TCP probe outcome.
    pub postgres: Result<String, ProbeError>,
    /// Valkey TCP `PING` probe outcome; none where there is no Valkey to ask.
    pub valkey: Option<Result<String, ProbeError>>,
    /// ClickHouse `GET /ping` probe outcome.
    pub clickhouse: Result<HttpAnswer, ProbeError>,
}

/// Outcome of asking OneUptime `POST /api/admin/health/doctor`.
#[derive(Debug, Clone, PartialEq)]
pub enum ServerCheck {
    /// No usable cluster key was in the `server-secrets` volume.
    KeyMissing,
    /// The app was asked with the key from the `server-secrets` volume.
    Asked(Asked),
}

/// Runtime context for [`run`], allowing deterministic tests.
pub struct QuickstartContext<'a> {
    /// Environment variable reader (process environment in production).
    pub env: &'a dyn Fn(&str) -> Option<String>,
    /// Current UTC timestamp for the JSON report.
    pub now: DateTime<Utc>,
    /// Container hostname (used to query `/containers/{hostname}/json` on the Docker socket).
    pub hostname: String,
    /// Deadline for datastore, readiness, and Docker socket checks.
    pub check_timeout: Duration,
    /// Deadline for `POST /api/admin/health/doctor`.
    pub server_timeout: Duration,
}

impl fmt::Debug for QuickstartContext<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QuickstartContext")
            .field("now", &self.now)
            .field("hostname", &self.hostname)
            .field("check_timeout", &self.check_timeout)
            .field("server_timeout", &self.server_timeout)
            .finish_non_exhaustive()
    }
}

fn non_empty_env(env: &dyn Fn(&str) -> Option<String>, key: &str) -> Option<String> {
    env(key).filter(|value| !value.is_empty())
}

fn port_of(env: &dyn Fn(&str) -> Option<String>, key: &str, default: u16) -> u16 {
    non_empty_env(env, key)
        .and_then(|raw| raw.trim().parse::<u16>().ok())
        .filter(|port| *port > 0)
        .unwrap_or(default)
}

/// Reads the key `init-secrets` wrote to the `server-secrets` volume, matching
/// `"$(cat <file>)"`: strips only trailing `\n` characters and preserves spaces.
pub fn secret_of(folder: &Path, name: &str) -> String {
    match std::fs::read_to_string(folder.join(name)) {
        Ok(raw) => raw.trim_end_matches('\n').to_string(),
        Err(_) => String::new(),
    }
}

/// The datastores where the app reaches them: by service name on the
/// quickstart network, or where `.env` points them. The app has a Valkey only
/// when `.env` names one.
pub fn datastores_of(env: &dyn Fn(&str) -> Option<String>) -> Datastores {
    Datastores {
        postgres: Endpoint {
            host: non_empty_env(env, "DATABASE_HOST").unwrap_or_else(|| "postgres".to_string()),
            port: port_of(env, "DATABASE_PORT", 5432),
        },
        valkey: non_empty_env(env, "VALKEY_HOST")
            .or_else(|| non_empty_env(env, "REDIS_HOST"))
            .map(|host| Endpoint {
                host,
                port: port_of(env, "VALKEY_PORT", 6379),
            }),
        clickhouse: Endpoint {
            host: non_empty_env(env, "CLICKHOUSE_HOST").unwrap_or_else(|| "clickhouse".to_string()),
            port: port_of(env, "CLICKHOUSE_PORT", 8123),
        },
    }
}

fn app_endpoint_of(env: &dyn Fn(&str) -> Option<String>) -> Endpoint {
    Endpoint {
        host: non_empty_env(env, "SERVER_APP_HOSTNAME").unwrap_or_else(|| "app".to_string()),
        port: port_of(env, "APP_PORT", 3002),
    }
}

/// Why nothing answered, in words (`QuickstartDoctor.js`'s `reasonOf`).
pub fn reason_of(error: &ProbeError, host: &str, port: u16) -> String {
    match error.code.as_deref() {
        Some("ENOTFOUND" | "EAI_AGAIN") => {
            format!("the name {host} does not resolve here: a stopped container has no address on the network")
        }
        Some("ECONNREFUSED") => format!("nothing listens on port {port}"),
        Some("ETIMEDOUT") => format!("no answer within {} seconds", CHECK_TIMEOUT.as_secs()),
        _ => error.message.clone(),
    }
}

/// The start of what a server said, collapsed to one line and capped at 120 chars.
pub fn short_of(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() > 120 {
        format!("{}...", line.chars().take(117).collect::<String>())
    } else {
        line
    }
}

fn finding_with_component(
    id: &str,
    component: &str,
    level: Level,
    message: impl Into<String>,
    fix: Option<String>,
) -> Finding {
    let mut entry = Finding::new(id, level, message, fix);
    entry.component = Some(component.to_string());
    entry
}

/// Pure: what the datastores' answers say (`QuickstartDoctor.js`'s `datastoreFindingsOf`).
pub fn datastore_findings_of(stores: &Datastores, answers: &DatastoreAnswers) -> Vec<Finding> {
    let mut findings = Vec::with_capacity(3);
    let start_fix = |name: &str, store: &Endpoint, setting: &str| {
        if store.host == name {
            format!(
                "Start it with {COMPOSE} up -d. If it stops again, read why: {COMPOSE} logs {name} --tail=100"
            )
        } else {
            format!(
                "Check that it runs at {}, as {setting} in .env says, and that this server reaches it.",
                store.where_at()
            )
        }
    };

    match &answers.postgres {
        Err(error) => findings.push(finding_with_component(
            "postgres",
            "postgres",
            Level::Fix,
            format!(
                "PostgreSQL does not answer at {} ({}), so OneUptime can neither read nor save anything.",
                stores.postgres.where_at(),
                reason_of(error, &stores.postgres.host, stores.postgres.port)
            ),
            Some(start_fix("postgres", &stores.postgres, "DATABASE_HOST")),
        )),
        Ok(_) => findings.push(finding_with_component(
            "postgres-ok",
            "postgres",
            Level::Ok,
            format!("PostgreSQL answers at {}.", stores.postgres.where_at()),
            None,
        )),
    }

    match stores.valkey.as_ref().zip(answers.valkey.as_ref()) {
        None => findings.push(finding_with_component(
            "valkey-not-used",
            "valkey",
            Level::Ok,
            "OneUptime runs without Valkey and keeps its cache itself.",
            None,
        )),
        Some((store, Err(error))) => findings.push(finding_with_component(
            "valkey",
            "valkey",
            Level::Fix,
            format!(
                "Valkey does not answer at {} ({}), so nobody can sign in, and open pages no longer update by themselves.",
                store.where_at(),
                reason_of(error, &store.host, store.port)
            ),
            Some(start_fix("valkey", store, "VALKEY_HOST")),
        )),
        Some((store, Ok(_))) => findings.push(finding_with_component(
            "valkey-ok",
            "valkey",
            Level::Ok,
            format!("Valkey answers at {}.", store.where_at()),
            None,
        )),
    }

    match &answers.clickhouse {
        Err(error) => findings.push(finding_with_component(
            "clickhouse",
            "clickhouse",
            Level::Fix,
            format!(
                "ClickHouse does not answer at {} ({}), so logs, traces and metrics are neither saved nor shown.",
                stores.clickhouse.where_at(),
                reason_of(error, &stores.clickhouse.host, stores.clickhouse.port)
            ),
            Some(start_fix("clickhouse", &stores.clickhouse, "CLICKHOUSE_HOST")),
        )),
        Ok(answer) if answer.status != 200 => findings.push(finding_with_component(
            "clickhouse",
            "clickhouse",
            Level::Fix,
            format!(
                "ClickHouse answers its /ping at {} with HTTP {}, not 200.",
                stores.clickhouse.where_at(),
                answer.status
            ),
            Some(format!("Read its log: {COMPOSE} logs clickhouse --tail=100")),
        )),
        Ok(_) => findings.push(finding_with_component(
            "clickhouse-ok",
            "clickhouse",
            Level::Ok,
            format!("ClickHouse answers at {}.", stores.clickhouse.where_at()),
            None,
        )),
    }

    findings
}

/// Pure: what the app's `/status/ready` answered (`QuickstartDoctor.js`'s `appFindingsOf`).
pub fn app_findings_of(app: &Endpoint, ready: &Result<HttpAnswer, ProbeError>) -> Vec<Finding> {
    let at = app.where_at();
    match ready {
        Err(error) => vec![finding_with_component(
            "app-not-answering",
            "app",
            Level::Fix,
            format!(
                "The app does not answer at {at} ({}), so nobody can use OneUptime.",
                reason_of(error, &app.host, app.port)
            ),
            Some(format!(
                "Start it with {COMPOSE} up -d, and read its log: {COMPOSE} logs app --tail=200"
            )),
        )],
        Ok(answer) if answer.status != 200 => {
            let suffix = if answer.body.is_empty() {
                String::new()
            } else {
                format!(": {}", short_of(&answer.body))
            };
            vec![finding_with_component(
                "app-not-ready",
                "app",
                Level::Fix,
                format!("The app answers at {at}, but is not ready (HTTP {}{suffix}).", answer.status),
                Some(format!(
                    "While OneUptime starts, this takes a few minutes; then run {DOCTOR_COMMAND} again. If it stays so, read the app's log: {COMPOSE} logs app --tail=200"
                )),
            )]
        }
        Ok(_) => vec![finding_with_component(
            "app-ready",
            "app",
            Level::Ok,
            format!("The app is ready at {at}."),
            None,
        )],
    }
}

/// Pure: what OneUptime said of itself, in the quickstart's words
/// (`QuickstartDoctor.js`'s `serverFindingsOf`).
pub fn server_findings_of(response: &ServerCheck, public_url: Option<&str>) -> Vec<Finding> {
    match response {
        ServerCheck::KeyMissing => vec![Finding::warn(
            "server-key-unreadable",
            "The cluster key is not in the server-secrets volume, or is a value OneUptime ships, so the doctor did not ask OneUptime how it is.",
            format!(
                "Start OneUptime with {COMPOSE} up -d: init-secrets writes the key on the first start. If .env sets ONEUPTIME_SECRET, give it a long random value, such as the output of openssl rand -hex 32, then run {COMPOSE} up -d --force-recreate app ingress."
            ),
        )],
        ServerCheck::Asked(asked) => {
            server_findings_with_words(Some(asked), public_url, &ServerWords::quickstart())
        }
    }
}

/// Pure: which products OneUptime switches off, in the quickstart's words
/// (`QuickstartDoctor.js`'s `productsFindingsOf`).
pub fn products_findings_of(
    response: Option<&ServerCheck>,
    public_url: Option<&str>,
) -> Vec<Finding> {
    let Some(ServerCheck::Asked(Ok(answer))) = response else {
        return Vec::new();
    };
    if answer.status != 200 {
        return Vec::new();
    }
    let Some(json) = answer.json.as_ref() else {
        return Vec::new();
    };
    products_findings_with_words(json.get("products"), public_url, &ServerWords::quickstart())
}

/// Pure: the containers' states as Docker lists them for this quickstart's
/// project (`QuickstartDoctor.js`'s `containerFindingsOf`).
pub fn container_findings_of(containers: &[Value]) -> Vec<Finding> {
    let logs = |service: &str| format!("{COMPOSE} logs {service} --tail=100");
    let services: Vec<(&str, &Value)> = containers
        .iter()
        .filter_map(|container| {
            let labels = container.get("Labels")?.as_object()?;
            let service = labels
                .get("com.docker.compose.service")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())?;
            let is_oneoff = labels
                .get("com.docker.compose.oneoff")
                .and_then(Value::as_str)
                == Some("True");
            (!is_oneoff).then_some((service, container))
        })
        .collect();

    if services.is_empty() {
        return vec![Finding::fix(
            "service-no-container",
            "This quickstart has no containers: OneUptime was never started here, or was removed.",
            format!("Start it with {COMPOSE} up -d."),
        )];
    }

    let mut findings = Vec::new();
    for (service, container) in &services {
        let state = container
            .get("State")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let status = container
            .get("Status")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .unwrap_or(state);

        if *service == "init-secrets" {
            if state != "exited" || status.starts_with("Exited (0)") {
                continue;
            }
            findings.push(finding_with_component(
                "init-secrets-failed",
                service,
                Level::Fix,
                format!("init-secrets did not finish ({status}), so OneUptime has no keys to start with."),
                Some(format!("Read why: {COMPOSE} logs init-secrets")),
            ));
            continue;
        }

        if state == "restarting" {
            findings.push(finding_with_component(
                "service-restarting",
                service,
                Level::Fix,
                format!("{service} keeps restarting ({status})."),
                Some(format!("Read why: {}", logs(service))),
            ));
        } else if state != "running" {
            findings.push(finding_with_component(
                "service-stopped",
                service,
                Level::Fix,
                format!("{service} is not running ({status})."),
                Some(format!(
                    "Start it with {COMPOSE} up -d, and read why it stopped: {}",
                    logs(service)
                )),
            ));
        } else if status.contains("(unhealthy)") {
            findings.push(finding_with_component(
                "service-unhealthy",
                service,
                Level::Fix,
                format!("{service} runs, but its health check fails ({status})."),
                Some(format!("Read why: {}", logs(service))),
            ));
        } else if status.contains("(health: starting)") {
            findings.push(finding_with_component(
                "service-starting",
                service,
                Level::Warn,
                format!("{service} is still starting ({status})."),
                Some(format!(
                    "Wait a few minutes, then run {DOCTOR_COMMAND} again."
                )),
            ));
        }
    }

    if findings.is_empty() {
        let mut names: Vec<&str> = services
            .iter()
            .map(|(service, _)| *service)
            .filter(|service| *service != "init-secrets")
            .collect();
        names.sort_unstable();
        findings.push(Finding::ok(
            "services-running",
            format!("Every container runs: {}.", names.join(", ")),
        ));
    }

    findings
}

/// The note when the containers' states could not be read, and why
/// (`QuickstartDoctor.js`'s `containersUncheckedOf`).
pub fn containers_unchecked_of(why: &str) -> Vec<Finding> {
    vec![Finding::new(
        "containers-unchecked",
        Level::Note,
        format!("The containers' states were not read: {why}."),
        Some(format!(
            "Run {COMPOSE} ps to see them, or give the doctor the Docker socket, read-only: {WITH_SOCKET_COMMAND}"
        )),
    )]
}

/// Pure: findings ordered worst first, preserving check order within each level.
pub fn ordered(findings: Vec<Finding>) -> Vec<Finding> {
    let mut out = Vec::with_capacity(findings.len());
    for level in LEVEL_ORDER {
        for entry in &findings {
            if entry.level == level {
                out.push(entry.clone());
            }
        }
    }
    out
}

/// Pure: the JSON report for `--json` (`DoctorReport.schema.json`).
pub fn report_of(
    now: DateTime<Utc>,
    host: Option<String>,
    findings: &[Finding],
    answer: Option<&Value>,
    exit_code: i32,
) -> Report {
    let version = answer
        .and_then(|value| value.get("version"))
        .and_then(|value| value.get("current"))
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_string);
    Report {
        schema_version: 1,
        tool: "quickstart-doctor",
        tool_version: Some(env!("CARGO_PKG_VERSION").to_string()),
        version,
        checked_at: now.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
        target: Target {
            kind: "docker-compose-quickstart",
            context: None,
            namespace: None,
            release: None,
            folder: None,
            host,
        },
        findings: findings
            .iter()
            .filter(|entry| entry.unchecked_count == 0)
            .map(report_finding_of)
            .collect(),
        skipped: skipped_of(answer),
        summary: summary_of(findings),
        exit_code,
    }
}

/// Help text printed by `--help` / `-h` (`QuickstartDoctor.js`'s `USAGE`).
pub fn usage() -> String {
    [
        "Checks a OneUptime started from compose.quickstart.yml, beside which you run it:",
        "",
        &format!("  {DOCTOR_COMMAND}               what is wrong, with the fix for each"),
        &format!("  {DOCTOR_COMMAND} --json        the run as one JSON document"),
        &format!("  {DOCTOR_COMMAND} --quiet       nothing when all is well"),
        &format!("  {DOCTOR_COMMAND} --exit-zero   exit 0 whatever it finds"),
        "",
        "With the containers' states too, given the Docker socket, read-only:",
        "",
        &format!("  {WITH_SOCKET_COMMAND}"),
    ]
    .join("\n")
}

async fn tcp_connect(
    host: &str,
    port: u16,
    hello: Option<&[u8]>,
    timeout: Duration,
) -> Result<String, ProbeError> {
    let work = async {
        let addrs: Vec<SocketAddr> = match lookup_host((host, port)).await {
            Ok(iter) => {
                let resolved: Vec<SocketAddr> = iter.collect();
                if resolved.is_empty() {
                    return Err(ProbeError::with_code(
                        "ENOTFOUND",
                        format!("failed to resolve {host}"),
                    ));
                }
                resolved
            }
            Err(error) => return Err(ProbeError::with_code("ENOTFOUND", error.to_string())),
        };
        let mut stream = ou_http_kit::connect_to_one_of(&addrs)
            .await
            .map_err(|error| ProbeError::with_code(io_code_of(error.kind()), error.to_string()))?;
        let Some(bytes) = hello else {
            return Ok(String::new());
        };
        stream
            .write_all(bytes)
            .await
            .map_err(|error| ProbeError::with_code(io_code_of(error.kind()), error.to_string()))?;
        let mut buf = [0u8; 4096];
        let read = stream
            .read(&mut buf)
            .await
            .map_err(|error| ProbeError::with_code(io_code_of(error.kind()), error.to_string()))?;
        if read == 0 {
            return Err(ProbeError::message_only(
                "it closed the connection without an answer",
            ));
        }
        Ok(String::from_utf8_lossy(&buf[..read]).into_owned())
    };
    match tokio::time::timeout(timeout, work).await {
        Ok(result) => result,
        Err(_) => Err(ProbeError::with_code("ETIMEDOUT", "timed out")),
    }
}

async fn http_get(
    host: &str,
    port: u16,
    path: &str,
    timeout: Duration,
) -> Result<HttpAnswer, ProbeError> {
    let request = Request {
        method: reqwest::Method::GET,
        url: format!("http://{host}:{port}{path}"),
        host: format!("{host}:{port}"),
        headers: Vec::new(),
        body: None,
        limit: MAX_BODY_BYTES,
        timeout,
        ca: None,
    };
    match exchange(&request).await {
        Ok(answer) => Ok(HttpAnswer {
            status: answer.status,
            body: answer.body,
        }),
        Err(NoAnswer::BadHeader(name)) => Err(ProbeError::with_code(
            "EINVAL",
            format!("invalid header {name}"),
        )),
        Err(NoAnswer::Failed(error)) => {
            let code = code_of(&error);
            if code == "ERROR" {
                Err(ProbeError::message_only(error.to_string()))
            } else {
                Err(ProbeError::with_code(code, error.to_string()))
            }
        }
    }
}

async fn ask_server(app: &Endpoint, secrets_folder: &Path, timeout: Duration) -> ServerCheck {
    let secret = secret_of(secrets_folder, "ONEUPTIME_SECRET");
    if is_shipped_secret_value(Some(&secret)) {
        return ServerCheck::KeyMissing;
    }
    let Ok(encoded) = encode_cluster_key_header_value(&secret) else {
        return ServerCheck::KeyMissing;
    };
    let request = Request {
        method: reqwest::Method::POST,
        url: format!("http://{}:{}{DOCTOR_PATH}", app.host, app.port),
        host: app.where_at(),
        headers: vec![(CLUSTER_KEY_HEADER.to_string(), encoded)],
        body: None,
        limit: MAX_BODY_BYTES,
        timeout,
        ca: None,
    };
    ServerCheck::Asked(ask(&request).await)
}

/// Decodes an HTTP/1.1 `Transfer-Encoding: chunked` payload, bounded to `limit` bytes.
pub fn decode_chunked(input: &[u8], limit: usize) -> Result<Vec<u8>, ProbeError> {
    let mut out = Vec::new();
    let mut cursor = input;
    loop {
        let Some(crlf) = cursor.windows(2).position(|w| w == b"\r\n") else {
            return Err(ProbeError::message_only("incomplete chunked response"));
        };
        let size_line = std::str::from_utf8(&cursor[..crlf])
            .map_err(|_| ProbeError::message_only("invalid chunk size header"))?;
        let hex_size = size_line.split(';').next().unwrap_or_default().trim();
        let size = usize::from_str_radix(hex_size, 16)
            .map_err(|_| ProbeError::message_only("invalid chunk size"))?;
        cursor = &cursor[crlf + 2..];
        if size == 0 {
            return Ok(out);
        }
        if cursor.len() < size + 2 {
            return Err(ProbeError::message_only("truncated chunk body"));
        }
        let room = limit.saturating_sub(out.len());
        out.extend_from_slice(&cursor[..size.min(room)]);
        cursor = &cursor[size + 2..];
    }
}

/// Parses an HTTP/1.x response read from a raw stream (such as the Docker Unix socket).
pub fn parse_http_response(raw: &[u8]) -> Result<HttpAnswer, ProbeError> {
    let Some(split) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Err(ProbeError::message_only("invalid HTTP response"));
    };
    let head = std::str::from_utf8(&raw[..split])
        .map_err(|_| ProbeError::message_only("non-UTF-8 HTTP response headers"))?;
    let mut lines = head.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| ProbeError::message_only("empty HTTP response"))?;
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| ProbeError::message_only("invalid HTTP status line"))?;
    let is_chunked = lines.any(|line| {
        line.split_once(':').is_some_and(|(name, value)| {
            name.trim().eq_ignore_ascii_case("transfer-encoding")
                && value.to_ascii_lowercase().contains("chunked")
        })
    });
    let raw_body = &raw[split + 4..];
    let body_bytes = if is_chunked {
        decode_chunked(raw_body, MAX_BODY_BYTES)?
    } else {
        raw_body[..raw_body.len().min(MAX_BODY_BYTES)].to_vec()
    };
    Ok(HttpAnswer {
        status,
        body: String::from_utf8_lossy(&body_bytes).into_owned(),
    })
}

#[cfg(unix)]
fn is_unix_socket(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.file_type().is_socket())
}

#[cfg(not(unix))]
fn is_unix_socket(_path: &Path) -> bool {
    false
}

#[cfg(unix)]
async fn unix_http_get(
    socket_path: &Path,
    path: &str,
    timeout: Duration,
) -> Result<HttpAnswer, ProbeError> {
    let work = async {
        let mut stream = tokio::net::UnixStream::connect(socket_path)
            .await
            .map_err(|error| {
                let code = if error.kind() == ErrorKind::PermissionDenied {
                    "EACCES"
                } else {
                    io_code_of(error.kind())
                };
                ProbeError::with_code(code, error.to_string())
            })?;
        let req = format!("GET {path} HTTP/1.1\r\nHost: docker\r\nConnection: close\r\n\r\n");
        stream
            .write_all(req.as_bytes())
            .await
            .map_err(|error| ProbeError::with_code(io_code_of(error.kind()), error.to_string()))?;
        let max_total = MAX_BODY_BYTES + MAX_UNIX_HEADER_OVERHEAD;
        let mut raw = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            let n = stream.read(&mut buf).await.map_err(|error| {
                ProbeError::with_code(io_code_of(error.kind()), error.to_string())
            })?;
            if n == 0 {
                break;
            }
            let room = max_total.saturating_sub(raw.len());
            if room == 0 {
                break;
            }
            raw.extend_from_slice(&buf[..n.min(room)]);
            if raw.len() >= max_total {
                break;
            }
        }
        parse_http_response(&raw)
    };
    match tokio::time::timeout(timeout, work).await {
        Ok(result) => result,
        Err(_) => Err(ProbeError::with_code("ETIMEDOUT", "timed out")),
    }
}

#[cfg(not(unix))]
async fn unix_http_get(
    _socket_path: &Path,
    _path: &str,
    _timeout: Duration,
) -> Result<HttpAnswer, ProbeError> {
    Err(ProbeError::message_only(
        "Unix sockets are not supported on this platform",
    ))
}

async fn check_containers(socket_path: &Path, hostname: &str, timeout: Duration) -> Vec<Finding> {
    if !is_unix_socket(socket_path) {
        return containers_unchecked_of("this doctor has no Docker socket");
    }

    let own = unix_http_get(
        socket_path,
        &format!("/containers/{hostname}/json"),
        timeout,
    )
    .await;
    let own_body = match own {
        Ok(answer) if answer.status == 200 => answer.body,
        Ok(answer) => {
            return containers_unchecked_of(&format!(
                "Docker did not say which project this doctor runs in (HTTP {})",
                answer.status
            ));
        }
        Err(error) => {
            if error.code.as_deref() == Some("EACCES") {
                return containers_unchecked_of(
                    "this doctor may not use the Docker socket (run it with -u root)",
                );
            }
            return containers_unchecked_of(&format!(
                "Docker did not say which project this doctor runs in ({})",
                reason_of(&error, "docker", 0)
            ));
        }
    };

    let project = serde_json::from_str::<Value>(&own_body)
        .ok()
        .and_then(|json| {
            json.get("Config")?
                .get("Labels")?
                .get("com.docker.compose.project")?
                .as_str()
                .filter(|name| !name.is_empty())
                .map(str::to_string)
        });
    let Some(project) = project else {
        return containers_unchecked_of("this doctor does not run under Docker Compose");
    };

    let filters = serde_json::json!({
        "label": [format!("com.docker.compose.project={project}")],
    })
    .to_string();
    let query: String = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("all", "1")
        .append_pair("filters", &filters)
        .finish();
    let listed = unix_http_get(socket_path, &format!("/containers/json?{query}"), timeout).await;
    let body = match listed {
        Ok(answer) if answer.status == 200 => answer.body,
        Ok(answer) => {
            return containers_unchecked_of(&format!(
                "Docker did not list them ({})",
                answer.status
            ));
        }
        Err(error) => {
            return containers_unchecked_of(&format!(
                "Docker did not list them ({})",
                reason_of(&error, "docker", 0)
            ));
        }
    };
    match serde_json::from_str::<Value>(&body) {
        Ok(Value::Array(containers)) => container_findings_of(&containers),
        Ok(_) => container_findings_of(&[]),
        Err(error) => containers_unchecked_of(&format!("Docker did not list them ({error})")),
    }
}

/// Reads the container's UTS hostname without `unsafe` (matching Node's `os.hostname()`).
pub fn system_hostname() -> String {
    for path in ["/proc/sys/kernel/hostname", "/etc/hostname"] {
        if let Ok(raw) = std::fs::read_to_string(path) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    std::env::var("HOSTNAME").unwrap_or_default()
}

/// Runs the quickstart doctor and prints to `console`; returns the exit code.
pub async fn run(
    argv: &[String],
    console: &mut Console<'_>,
    context: &QuickstartContext<'_>,
) -> i32 {
    let as_json = argv.iter().any(|arg| arg == "--json");
    let quiet = !as_json && argv.iter().any(|arg| arg == "--quiet");
    let is_exit_zero = argv.iter().any(|arg| arg == "--exit-zero");
    let host = non_empty_env(context.env, "HOST")
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty());

    if argv.iter().any(|arg| arg == "--help" || arg == "-h") {
        console.say(&usage());
        return 0;
    }

    let unknown: Vec<&str> = argv
        .iter()
        .map(String::as_str)
        .filter(|arg| !OPTIONS.contains(arg))
        .collect();
    if !unknown.is_empty() {
        let said = format!(
            "{} is not an option of the quickstart's doctor.",
            unknown.join(" ")
        );
        let fix = format!("Run {DOCTOR_COMMAND} --help for its options.");
        if as_json {
            let findings = vec![Finding::fix("doctor-option-invalid", said, fix)];
            console.say(&report_of(context.now, host, &findings, None, 2).to_json());
        } else {
            console.say(&format!("{said} {fix}"));
        }
        return 2;
    }

    let stores = datastores_of(context.env);
    let app = app_endpoint_of(context.env);
    let secrets_folder = PathBuf::from(
        non_empty_env(context.env, "DOCTOR_SECRETS_FOLDER")
            .unwrap_or_else(|| DEFAULT_SECRETS_FOLDER.to_string()),
    );
    let docker_socket = PathBuf::from(
        non_empty_env(context.env, "DOCTOR_DOCKER_SOCKET")
            .unwrap_or_else(|| DEFAULT_DOCKER_SOCKET.to_string()),
    );
    let public_url = host.as_ref().map(|h| {
        let protocol = non_empty_env(context.env, "HTTP_PROTOCOL")
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| "http".to_string());
        format!("{protocol}://{h}")
    });

    let (postgres, valkey, clickhouse, ready, containers) = tokio::join!(
        tcp_connect(
            &stores.postgres.host,
            stores.postgres.port,
            None,
            context.check_timeout
        ),
        async {
            let store = stores.valkey.as_ref()?;
            let hello: Option<&[u8]> = Some(b"PING\r\n");
            Some(tcp_connect(&store.host, store.port, hello, context.check_timeout).await)
        },
        http_get(
            &stores.clickhouse.host,
            stores.clickhouse.port,
            "/ping",
            context.check_timeout
        ),
        http_get(&app.host, app.port, READY_PATH, context.check_timeout),
        check_containers(&docker_socket, &context.hostname, context.check_timeout),
    );

    // OneUptime is asked only when the app answers at all, ready or not.
    let response = if ready.is_err() {
        None
    } else {
        Some(ask_server(&app, &secrets_folder, context.server_timeout).await)
    };

    let mut all = datastore_findings_of(
        &stores,
        &DatastoreAnswers {
            postgres,
            valkey,
            clickhouse,
        },
    );
    all.extend(app_findings_of(&app, &ready));
    if let Some(ref server_resp) = response {
        all.extend(server_findings_of(server_resp, public_url.as_deref()));
    }
    all.extend(products_findings_of(
        response.as_ref(),
        public_url.as_deref(),
    ));
    all.extend(containers);

    let findings = ordered(all);
    let code = i32::from(findings.iter().any(|entry| entry.level == Level::Fix));
    let exit_code = if is_exit_zero { 0 } else { code };

    let answer_json = match &response {
        Some(ServerCheck::Asked(Ok(answer))) => answer.json.as_ref(),
        _ => None,
    };

    if as_json {
        console.say(&report_of(context.now, host, &findings, answer_json, exit_code).to_json());
        return exit_code;
    }

    if quiet {
        let lines = quiet_lines_of(&findings, &summary_of(&findings));
        if !lines.is_empty() {
            console.say(&lines.join("\n"));
        }
        return exit_code;
    }

    console.say(&format!(
        "Checking this OneUptime{}:",
        host.as_ref()
            .map(|h| format!(" at {h}"))
            .unwrap_or_default()
    ));
    for entry in &findings {
        console.say(&entry.text());
    }
    console.say("");
    console.say(&summary_of(&findings));
    if findings
        .iter()
        .any(|entry| matches!(entry.level, Level::Fix | Level::Warn))
    {
        console.say(&format!("The Docker Compose guide has more: {DOCS_URL}"));
    }

    exit_code
}

/// Runs `oneuptime doctor --quickstart` against the live container environment.
pub async fn main(argv: &[String]) -> i32 {
    let (mut out, mut err) = (std::io::stdout(), std::io::stderr());
    let mut input = std::io::stdin().lock();
    let mut console = Console::new(&mut out, &mut err, &mut input);
    let env = |key: &str| std::env::var(key).ok();
    let context = QuickstartContext {
        env: &env,
        now: Utc::now(),
        hostname: system_hostname(),
        check_timeout: CHECK_TIMEOUT,
        server_timeout: SERVER_TIMEOUT,
    };
    run(argv, &mut console, &context).await
}
