//! In-container fallback checks when OneUptime is not ready at the ingress,
//! plus datastore volume disk space checks (`Scripts/Install/DoctorInContainers.js`).

use std::fmt;
use std::fs;
use std::path::Path;

use super::finding::Finding;
use super::kubernetes::{app_answer_of, AppAnswer};
use super::services::COMMAND_TIMEOUT;
use crate::compose::{compose, words};
use crate::console::listed;
use crate::init::gigabytes;
use crate::runner::{Finished, Input, Runner};
use crate::settings::{Environment, Settings};
use crate::CONFIG_FILE;

/// Compose service names for app and bundled datastores.
pub const APP_SERVICE: &str = "app";
pub const POSTGRES_SERVICE: &str = "postgres";
pub const VALKEY_SERVICE: &str = "valkey";
pub const CLICKHOUSE_SERVICE: &str = "clickhouse";

pub const POSTGRES_MARK: &str = "oneuptime-postgres:";
pub const VALKEY_MARK: &str = "oneuptime-valkey:";
pub const CLICKHOUSE_MARK: &str = "oneuptime-clickhouse:";

const POSTGRES_CONNECT_TIMEOUT_SECONDS: u64 = 5;
const VALKEY_FULL_SHARE: f64 = 0.95;
const CHANGE_PASSWORD_DOCS_URL: &str =
    "https://oneuptime.com/docs/installation/docker-compose#change-the-database-password";
const FREE_DISK_FIX: &str = "Free up space: npm run cleanup removes the images of earlier OneUptime releases that no container uses, and nothing of another project on this server. Never remove a volume: OneUptime keeps its data in its volumes.";

/// Script executed inside `postgres` container via `sh -c`. Reads `DATABASE_PASSWORD` from stdin.
pub const POSTGRES_CHECK_SCRIPT: &str = "IFS= read -r PGPASSWORD\nexport PGPASSWORD\nexport PGCONNECT_TIMEOUT=5\nif said=$(psql -X -w -q -t -A -h \"$1\" -p \"$2\" -U \"$3\" -d \"$4\" -c \"select 1\" 2>&1); then\n  echo oneuptime-postgres:accepted\nelse\n  echo oneuptime-postgres:refused\n  printf \"%s\\n\" \"$said\"\nfi";

/// Script executed inside `valkey` container via `sh -c`.
pub const VALKEY_CHECK_SCRIPT: &str = "if [ -n \"$VALKEY_PASSWORD\" ]; then REDISCLI_AUTH=\"$VALKEY_PASSWORD\"; export REDISCLI_AUTH; fi\nif said=$(valkey-cli -h 127.0.0.1 INFO memory 2>&1); then\n  echo oneuptime-valkey:answered\nelse\n  echo oneuptime-valkey:failed\nfi\nprintf \"%s\\n\" \"$said\"";

/// Script executed inside `clickhouse` container via `sh -c`.
pub const CLICKHOUSE_CHECK_SCRIPT: &str = "if said=$(wget -q -O - http://127.0.0.1:8123/ping 2>&1); then\n  echo oneuptime-clickhouse:answered\nelse\n  echo oneuptime-clickhouse:failed\nfi\nprintf \"%s\\n\" \"$said\"";

const DATA_DIRECTORIES: [(&str, &str); 3] = [
    (POSTGRES_SERVICE, "/var/lib/postgresql/data"),
    (CLICKHOUSE_SERVICE, "/var/lib/clickhouse"),
    (VALKEY_SERVICE, "/data"),
];

fn output_lines(text: &str) -> Vec<String> {
    text.split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
}

fn why_not_run_of(result: &Finished) -> String {
    if result.did_time_out() {
        return "it did not finish in time".to_string();
    }
    if let Some(error) = &result.error {
        return format!("it did not run: {error}");
    }
    let first = output_lines(&result.stderr)
        .into_iter()
        .chain(output_lines(&result.stdout))
        .next();
    if let Some(said) = first {
        return if said.chars().count() > 200 {
            format!("{}...", said.chars().take(200).collect::<String>())
        } else {
            said
        };
    }
    format!("it ended with exit code {}", result.code())
}

fn marked_answer_of(stdout: &str, mark: &str) -> Option<(String, Vec<String>)> {
    let lines = output_lines(stdout);
    let idx = lines.iter().rposition(|line| line.starts_with(mark))?;
    let word = lines[idx][mark.len()..].trim().to_string();
    let said = lines[idx + 1..].to_vec();
    Some((word, said))
}

/// Asks the app for its health check from inside the `app` container via
/// `docker compose exec -T app oneuptime in-container doctor`.
pub fn ask_the_app(runner: &dyn Runner, folder: &Path, env: &Environment) -> Option<AppAnswer> {
    let result = runner.run(
        &compose(
            folder,
            env,
            &words(&[
                "exec",
                "-T",
                APP_SERVICE,
                "oneuptime",
                "in-container",
                "doctor",
            ]),
        )
        .timeout(COMMAND_TIMEOUT),
    );
    app_answer_of(&result)
}

/// PostgreSQL connection settings from `config.env`, with Compose defaults.
#[derive(Clone, PartialEq, Eq)]
pub struct DatabaseConfig {
    pub host: String,
    pub port: String,
    pub user: String,
    pub name: String,
    pub password: String,
}

impl fmt::Debug for DatabaseConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DatabaseConfig")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("user", &self.user)
            .field("name", &self.name)
            .field("password", &"[REDACTED]")
            .finish()
    }
}

/// Reads PostgreSQL connection parameters from `config.env` (honoring `DATABASE_PASSWORD_FILE`).
pub fn database_of(settings: &Settings) -> DatabaseConfig {
    let val = |key: &str, fallback: &str| -> String {
        let trimmed = settings.trimmed(key);
        if trimmed.is_empty() {
            fallback.to_string()
        } else {
            trimmed
        }
    };
    let password_from_file = {
        let path = settings.trimmed("DATABASE_PASSWORD_FILE");
        if path.is_empty() {
            None
        } else {
            fs::read_to_string(&path)
                .ok()
                .map(|contents| contents.trim().to_string())
                .filter(|secret| !secret.is_empty())
        }
    };
    DatabaseConfig {
        host: val("DATABASE_HOST", POSTGRES_SERVICE),
        port: val("DATABASE_PORT", "5432"),
        user: val("DATABASE_USERNAME", "postgres"),
        name: val("DATABASE_NAME", "oneuptimedb"),
        password: password_from_file.unwrap_or_else(|| {
            settings
                .get("DATABASE_PASSWORD")
                .unwrap_or_default()
                .to_string()
        }),
    }
}

/// Outcome of probing PostgreSQL inside its container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PostgresAnswer {
    Accepted,
    Refused { reason: &'static str, said: String },
    Unchecked { why: String },
}

fn match_postgres_refusal(text: &str) -> Option<&'static str> {
    let lower = text.to_ascii_lowercase();
    if lower.contains("password authentication failed") {
        return Some("password");
    }
    if lower.contains("no password supplied") {
        return Some("no-password");
    }
    if lower.contains("too many clients")
        || lower.contains("remaining connection slots are reserved")
    {
        return Some("too-many-clients");
    }
    if lower.contains("database \"") && lower.contains("\" does not exist") {
        return Some("no-database");
    }
    if lower.contains("role \"") && lower.contains("\" does not exist") {
        return Some("no-user");
    }
    if lower.contains("the database system is starting up")
        || lower.contains("the database system is in recovery mode")
        || lower.contains("the database system is not yet accepting connections")
    {
        return Some("starting");
    }
    if lower.contains("the database system is shutting down") {
        return Some("shutting-down");
    }
    if lower.contains("could not translate host name")
        || lower.contains("name or service not known")
        || lower.contains("temporary failure in name resolution")
    {
        return Some("unresolved");
    }
    if lower.contains("timeout expired") {
        return Some("timeout");
    }
    if lower.contains("connection refused")
        || lower.contains("no route to host")
        || lower.contains("could not connect to server")
    {
        return Some("not-listening");
    }
    None
}

/// What follows `word` in `text`, whatever its case. A database answers in its own language, so
/// `text` may be written in any script.
fn after<'t>(text: &'t str, word: &str) -> Option<&'t str> {
    let start = text.get(..word.len())?;
    start
        .eq_ignore_ascii_case(word)
        .then(|| text[word.len()..].trim_start())
}

fn psql_line_of(line: &str) -> String {
    let line = line.trim();
    let said = match after(line, "psql:") {
        Some(said) => after(said, "error:").unwrap_or(said),
        None => line,
    };
    said.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Parses output of [`POSTGRES_CHECK_SCRIPT`] (`postgresAnswerOf`).
pub fn postgres_answer_of(result: &Finished) -> PostgresAnswer {
    let answered = if result.error.is_none() {
        marked_answer_of(&result.stdout, POSTGRES_MARK)
    } else {
        None
    };
    let Some((word, raw_said)) = answered else {
        return PostgresAnswer::Unchecked {
            why: why_not_run_of(result),
        };
    };
    if word == "accepted" {
        return PostgresAnswer::Accepted;
    }
    if word != "refused" {
        return PostgresAnswer::Unchecked {
            why: why_not_run_of(result),
        };
    }
    let said: Vec<String> = raw_said
        .iter()
        .map(|l| psql_line_of(l))
        .filter(|l| !l.is_empty())
        .collect();
    let joined = said.join("\n");
    let known = match_postgres_refusal(&joined);
    let telling = match known {
        Some(reason) => said
            .iter()
            .find(|line| match_postgres_refusal(line) == Some(reason))
            .cloned()
            .unwrap_or_default(),
        None => said.last().cloned().unwrap_or_default(),
    };
    PostgresAnswer::Refused {
        reason: known.unwrap_or("other"),
        said: telling,
    }
}

/// Probes PostgreSQL inside the `postgres` container, passing `DATABASE_PASSWORD`
/// on stdin (never on the command line).
pub fn check_postgres(
    runner: &dyn Runner,
    folder: &Path,
    env: &Environment,
    settings: &Settings,
) -> PostgresAnswer {
    let db = database_of(settings);
    let cmd = compose(
        folder,
        env,
        &[
            "exec".to_string(),
            "-T".to_string(),
            POSTGRES_SERVICE.to_string(),
            "sh".to_string(),
            "-c".to_string(),
            POSTGRES_CHECK_SCRIPT.to_string(),
            "oneuptime-doctor".to_string(),
            db.host,
            db.port,
            db.user,
            db.name,
        ],
    )
    .stdin(Input::Bytes(format!("{}\n", db.password).into_bytes()))
    .timeout(COMMAND_TIMEOUT);
    postgres_answer_of(&runner.run(&cmd))
}

/// Converts a [`PostgresAnswer`] into doctor findings (`postgresFindings`).
pub fn postgres_findings(answer: &PostgresAnswer, settings: &Settings) -> Vec<Finding> {
    let db = database_of(settings);
    let where_str = format!("{}:{}", db.host, db.port);
    let bundled = db.host == POSTGRES_SERVICE;
    let its = if bundled {
        "PostgreSQL".to_string()
    } else {
        format!("The PostgreSQL at {where_str}")
    };
    let read_log = if bundled {
        "Read its log with npm run logs -- postgres.".to_string()
    } else {
        format!("Check that the PostgreSQL at {where_str} runs, and that this server can reach it.")
    };
    let password_fix = if bundled {
        format!(
            "PostgreSQL keeps the password it was created with: put that one back in DATABASE_PASSWORD, or change it in PostgreSQL and in {CONFIG_FILE} together, as {CHANGE_PASSWORD_DOCS_URL} shows. Then run npm start."
        )
    } else {
        format!(
            "Set DATABASE_PASSWORD in {CONFIG_FILE} to the password of {} on {}, then run npm start.",
            db.user, db.host
        )
    };
    let database_fix = if bundled {
        format!("Set DATABASE_NAME in {CONFIG_FILE} back to the database PostgreSQL was created with, then run npm start.")
    } else {
        format!(
            "Create the database {} on {}, or set DATABASE_NAME in {CONFIG_FILE} to the one OneUptime uses, then run npm start.",
            db.name, db.host
        )
    };
    let user_fix = if bundled {
        format!("Set DATABASE_USERNAME in {CONFIG_FILE} back to the user PostgreSQL was created with, then run npm start.")
    } else {
        format!(
            "Set DATABASE_USERNAME in {CONFIG_FILE} to a user of the PostgreSQL at {}, then run npm start.",
            db.host
        )
    };
    let listening_fix = if bundled && db.port != "5432" {
        format!("The bundled PostgreSQL listens on port 5432: set DATABASE_PORT in {CONFIG_FILE} to 5432, then run npm start.")
    } else {
        read_log.clone()
    };

    match answer {
        PostgresAnswer::Accepted => vec![Finding::note(
            "postgres-password-accepted",
            format!("{its} accepts the DATABASE_PASSWORD in {CONFIG_FILE}, so the app can sign in to its database."),
        )],
        PostgresAnswer::Unchecked { why } => vec![Finding::note(
            "postgres-password-unchecked",
            format!("The doctor could not check whether PostgreSQL accepts the DATABASE_PASSWORD in {CONFIG_FILE}: {why}."),
        )],
        PostgresAnswer::Refused { reason, said } => {
            let mut entry = match *reason {
                "password" => Finding::fix(
                    "postgres-password-refused",
                    format!("{its} refuses the DATABASE_PASSWORD in {CONFIG_FILE}, so OneUptime cannot use its database."),
                    password_fix,
                ),
                "no-password" => Finding::fix(
                    "postgres-password-empty",
                    format!(
                        "DATABASE_PASSWORD in {CONFIG_FILE} is empty, and {} asks for a password, so OneUptime cannot use its database.",
                        if bundled {
                            "PostgreSQL".to_string()
                        } else {
                            format!("the PostgreSQL at {where_str}")
                        }
                    ),
                    password_fix,
                ),
                "too-many-clients" => Finding::fix(
                    "postgres-too-many-connections",
                    format!("{its} refuses new connections: it already has as many as it allows, so OneUptime cannot connect."),
                    if bundled {
                        format!("Restart it with npm run stop, then npm start, which closes the connections it holds. If it happens again, raise POSTGRES_MAX_CONNECTIONS in {CONFIG_FILE} (500 unless set), then run npm start.")
                    } else {
                        format!("Close the connections something else holds on {}, or raise its max_connections.", db.host)
                    },
                ),
                "no-database" => Finding::fix(
                    "postgres-database-missing",
                    format!("{its} has no database {}, the DATABASE_NAME in {CONFIG_FILE}, so OneUptime cannot use it.", db.name),
                    database_fix,
                ),
                "no-user" => Finding::fix(
                    "postgres-user-missing",
                    format!("{its} has no user {}, the DATABASE_USERNAME in {CONFIG_FILE}, so OneUptime cannot sign in to it.", db.user),
                    user_fix,
                ),
                "starting" => Finding::warn(
                    "postgres-starting",
                    format!("{its} is still starting, or recovering after it stopped, so it does not take connections yet."),
                    format!(
                        "Wait a minute, then run npm run doctor again.{}",
                        if bundled {
                            " npm run logs -- postgres shows how far it is."
                        } else {
                            ""
                        }
                    ),
                ),
                "shutting-down" => Finding::warn(
                    "postgres-shutting-down",
                    format!("{its} is shutting down, so it does not take connections."),
                    if bundled {
                        "Once it has stopped, run npm start to start it again.".to_string()
                    } else {
                        format!("Start the PostgreSQL at {where_str} again.")
                    },
                ),
                "unresolved" => Finding::fix(
                    "postgres-host-unresolved",
                    format!("DATABASE_HOST in {CONFIG_FILE}, {}, is a name OneUptime's containers cannot resolve, so OneUptime cannot reach its database.", db.host),
                    format!("Set DATABASE_HOST in {CONFIG_FILE} to postgres for the bundled PostgreSQL, or to an address of your PostgreSQL that this server can reach, then run npm start."),
                ),
                "timeout" => Finding::fix(
                    "postgres-not-answering",
                    format!(
                        "{} at {where_str}, the DATABASE_HOST and DATABASE_PORT in {CONFIG_FILE}, does not answer within {POSTGRES_CONNECT_TIMEOUT_SECONDS} seconds, so OneUptime cannot use its database.",
                        if bundled { "PostgreSQL" } else { "The PostgreSQL" }
                    ),
                    listening_fix,
                ),
                "not-listening" => Finding::fix(
                    "postgres-not-listening",
                    format!("Nothing takes connections at {where_str}, the DATABASE_HOST and DATABASE_PORT in {CONFIG_FILE}, so OneUptime cannot reach its database."),
                    listening_fix,
                ),
                _ => Finding::warn(
                    "postgres-refused",
                    format!("The doctor could not tell whether PostgreSQL accepts the DATABASE_PASSWORD in {CONFIG_FILE}: it refused the connection for another reason."),
                    read_log,
                ),
            };
            if !said.is_empty() {
                entry.details = vec![said.clone()];
            }
            vec![entry]
        }
    }
}

/// Outcome of probing Valkey inside its container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValkeyAnswer {
    Answered {
        used: u64,
        max: u64,
        used_text: String,
        max_text: String,
    },
    Failed {
        said: String,
    },
    Unchecked {
        why: String,
    },
}

fn info_field_of<'a>(lines: &'a [String], name: &str) -> Option<&'a str> {
    let prefix = format!("{name}:");
    lines
        .iter()
        .find_map(|line| line.strip_prefix(&prefix).map(str::trim))
}

/// Parses output of [`VALKEY_CHECK_SCRIPT`] (`valkeyAnswerOf`).
pub fn valkey_answer_of(result: &Finished) -> ValkeyAnswer {
    let answered = if result.error.is_none() {
        marked_answer_of(&result.stdout, VALKEY_MARK)
    } else {
        None
    };
    let Some((word, said)) = answered else {
        return ValkeyAnswer::Unchecked {
            why: why_not_run_of(result),
        };
    };
    let used = info_field_of(&said, "used_memory").and_then(|v| v.parse::<u64>().ok());
    let max = info_field_of(&said, "maxmemory")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);
    if word != "answered" || used.is_none() {
        return ValkeyAnswer::Failed {
            said: said.last().cloned().unwrap_or_default(),
        };
    }
    let used = used.unwrap_or(0);
    ValkeyAnswer::Answered {
        used,
        max,
        used_text: info_field_of(&said, "used_memory_human")
            .map_or_else(|| format!("{used}B"), str::to_string),
        max_text: info_field_of(&said, "maxmemory_human")
            .map_or_else(|| format!("{max}B"), str::to_string),
    }
}

/// Probes Valkey inside the `valkey` container.
pub fn check_valkey(runner: &dyn Runner, folder: &Path, env: &Environment) -> ValkeyAnswer {
    let cmd = compose(
        folder,
        env,
        &[
            "exec".to_string(),
            "-T".to_string(),
            VALKEY_SERVICE.to_string(),
            "sh".to_string(),
            "-c".to_string(),
            VALKEY_CHECK_SCRIPT.to_string(),
        ],
    )
    .timeout(COMMAND_TIMEOUT);
    valkey_answer_of(&runner.run(&cmd))
}

/// Converts a [`ValkeyAnswer`] into doctor findings (`valkeyFindings`).
pub fn valkey_findings(answer: &ValkeyAnswer) -> Vec<Finding> {
    match answer {
        ValkeyAnswer::Unchecked { why } => vec![Finding::note(
            "valkey-unchecked",
            format!("The doctor could not check Valkey from inside its container: {why}."),
        )],
        ValkeyAnswer::Failed { said } => {
            let mut entry = Finding::fix(
                "valkey",
                "Valkey does not answer inside its container, so nobody can sign in, and open pages no longer update by themselves.",
                "Read its log with npm run logs -- valkey.",
            );
            if !said.is_empty() {
                entry.details = vec![said.clone()];
            }
            vec![entry]
        }
        ValkeyAnswer::Answered {
            used,
            max,
            used_text,
            max_text,
        } => {
            if *max > 0 && (*used as f64) >= (*max as f64) * VALKEY_FULL_SHARE {
                vec![Finding::fix(
                    "valkey-memory",
                    format!(
                        "Valkey is full: it holds {used_text} of the {max_text} it may use (VALKEY_MAX_MEMORY), so OneUptime refuses telemetry, and nobody can sign in once the rest is used."
                    ),
                    format!(
                        "If the server has memory to spare, raise VALKEY_MAX_MEMORY in {CONFIG_FILE}, then run npm start."
                    ),
                )]
            } else {
                vec![Finding::ok(
                    "valkey-ok",
                    if *max > 0 {
                        format!(
                            "Valkey answers, and holds {used_text} of the {max_text} it may use."
                        )
                    } else {
                        format!("Valkey answers, and holds {used_text}.")
                    },
                )]
            }
        }
    }
}

/// Outcome of probing ClickHouse inside its container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClickhouseAnswer {
    Answered,
    Failed { said: String },
    Unchecked { why: String },
}

/// Parses output of [`CLICKHOUSE_CHECK_SCRIPT`] (`clickhouseAnswerOf`).
pub fn clickhouse_answer_of(result: &Finished) -> ClickhouseAnswer {
    let answered = if result.error.is_none() {
        marked_answer_of(&result.stdout, CLICKHOUSE_MARK)
    } else {
        None
    };
    let Some((word, said)) = answered else {
        return ClickhouseAnswer::Unchecked {
            why: why_not_run_of(result),
        };
    };
    if word == "answered" {
        ClickhouseAnswer::Answered
    } else {
        ClickhouseAnswer::Failed {
            said: said.last().cloned().unwrap_or_default(),
        }
    }
}

/// Probes ClickHouse inside the `clickhouse` container.
pub fn check_clickhouse(runner: &dyn Runner, folder: &Path, env: &Environment) -> ClickhouseAnswer {
    let cmd = compose(
        folder,
        env,
        &[
            "exec".to_string(),
            "-T".to_string(),
            CLICKHOUSE_SERVICE.to_string(),
            "sh".to_string(),
            "-c".to_string(),
            CLICKHOUSE_CHECK_SCRIPT.to_string(),
        ],
    )
    .timeout(COMMAND_TIMEOUT);
    clickhouse_answer_of(&runner.run(&cmd))
}

/// Converts a [`ClickhouseAnswer`] into doctor findings (`clickhouseFindings`).
pub fn clickhouse_findings(answer: &ClickhouseAnswer) -> Vec<Finding> {
    match answer {
        ClickhouseAnswer::Unchecked { why } => vec![Finding::note(
            "clickhouse-unchecked",
            format!("The doctor could not check ClickHouse from inside its container: {why}."),
        )],
        ClickhouseAnswer::Failed { said } => {
            let mut entry = Finding::fix(
                "clickhouse",
                "ClickHouse does not answer inside its container, so OneUptime cannot store or show telemetry.",
                "Read its log with npm run logs -- clickhouse.",
            );
            if !said.is_empty() {
                entry.details = vec![said.clone()];
            }
            vec![entry]
        }
        ClickhouseAnswer::Answered => {
            vec![Finding::ok("clickhouse-ok", "ClickHouse answers.")]
        }
    }
}

/// Runs in-container checks on healthy bundled datastores when the app could not answer.
pub fn datastore_findings(
    runner: &dyn Runner,
    folder: &Path,
    env: &Environment,
    settings: &Settings,
    services: &[String],
    healthy: &[String],
) -> Vec<Finding> {
    let is_healthy = |svc: &str| healthy.iter().any(|h| h == svc);
    let mut findings = Vec::new();
    if is_healthy(POSTGRES_SERVICE) {
        findings.extend(postgres_findings(
            &check_postgres(runner, folder, env, settings),
            settings,
        ));
    } else if !services.iter().any(|s| s == POSTGRES_SERVICE) {
        findings.push(Finding::note(
            "postgres-password-unchecked",
            format!(
                "The doctor could not check whether PostgreSQL accepts the DATABASE_PASSWORD in {CONFIG_FILE}: this install runs no postgres container to check it from."
            ),
        ));
    }
    if is_healthy(VALKEY_SERVICE) {
        findings.extend(valkey_findings(&check_valkey(runner, folder, env)));
    }
    if is_healthy(CLICKHOUSE_SERVICE) {
        findings.extend(clickhouse_findings(&check_clickhouse(runner, folder, env)));
    }
    findings
}

// ============================================================================
// Volume Disk Space Checks (DoctorInContainers.js::volumeDisksOf / volumeDiskFindings)
// ============================================================================

/// Disk entry parsed from `df -Pk <path>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeDisk {
    pub filesystem: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
}

/// Parses `df -Pk <path>` into a [`VolumeDisk`] (`DoctorInContainers.js::diskOf`).
pub fn disk_entry_of(output: &str) -> Option<VolumeDisk> {
    let lines: Vec<&str> = output.trim().split('\n').collect();
    if lines.len() < 2 {
        return None;
    }
    let fields: Vec<&str> = lines.last()?.split_whitespace().collect();
    if fields.len() < 6 {
        return None;
    }
    let total_blocks: u64 = fields[1].parse().ok()?;
    let free_blocks: u64 = fields[3].parse().ok()?;
    Some(VolumeDisk {
        filesystem: fields[0].to_string(),
        total_bytes: total_blocks.saturating_mul(1024),
        free_bytes: free_blocks.saturating_mul(1024),
    })
}

/// Reads `df -Pk` inside each running datastore container (`volumeDisksOf`).
pub fn volume_disks_of(
    runner: &dyn Runner,
    folder: &Path,
    env: &Environment,
    running_services: &[String],
) -> Vec<(String, Option<VolumeDisk>)> {
    DATA_DIRECTORIES
        .iter()
        .filter(|(service, _)| running_services.iter().any(|r| r == service))
        .map(|(service, dir)| {
            let res = runner.run(
                &compose(
                    folder,
                    env,
                    &words(&["exec", "-T", service, "df", "-Pk", "--", dir]),
                )
                .timeout(COMMAND_TIMEOUT),
            );
            let disk = res
                .succeeded()
                .then(|| disk_entry_of(&res.stdout))
                .flatten();
            ((*service).to_string(), disk)
        })
        .collect()
}

fn same_disk(one: &VolumeDisk, other: &VolumeDisk) -> bool {
    one.total_bytes == other.total_bytes
        && (one.filesystem == other.filesystem
            || one.free_bytes.abs_diff(other.free_bytes) < one.total_bytes / 100)
}

/// `DoctorInContainers.js::volumeDiskFindings`.
pub fn volume_disk_findings(
    root_disk: Option<&VolumeDisk>,
    root_directory: &str,
    volume_disks: &[(String, Option<VolumeDisk>)],
    minimum_free_bytes: u64,
) -> Vec<Finding> {
    struct Grouped {
        disk: VolumeDisk,
        volumes: Vec<String>,
    }
    let mut disks: Vec<Grouped> = Vec::new();
    for (service, disk) in volume_disks {
        let Some(disk) = disk else {
            continue;
        };
        if root_disk.is_some_and(|root| same_disk(disk, root)) {
            continue;
        }
        if let Some(existing) = disks.iter_mut().find(|g| same_disk(&g.disk, disk)) {
            existing.volumes.push(service.clone());
        } else {
            disks.push(Grouped {
                disk: disk.clone(),
                volumes: vec![service.clone()],
            });
        }
    }

    if root_disk.is_none() && disks.is_empty() {
        let where_text = if root_directory.is_empty() {
            "a path"
        } else {
            root_directory
        };
        return vec![Finding::note(
            "disk-unchecked",
            format!(
                "Free disk could not be checked: Docker keeps its images and data at {where_text} this computer cannot read, as Docker Desktop does inside its virtual machine, and no OneUptime database runs to read it from. On Docker Desktop, Settings > Resources shows how much disk Docker may use."
            ),
        )];
    }

    disks
        .into_iter()
        .map(|entry| {
            let volumes = format!(
                "the {} {}",
                listed(&entry.volumes),
                if entry.volumes.len() == 1 {
                    "volume is"
                } else {
                    "volumes are"
                }
            );
            let component = entry.volumes.join(", ");
            if entry.disk.free_bytes < minimum_free_bytes {
                let fix = if root_disk.is_some() {
                    FREE_DISK_FIX.to_string()
                } else {
                    format!(
                        "{FREE_DISK_FIX} On Docker Desktop, Settings > Resources sets how much disk Docker may use."
                    )
                };
                let mut finding = Finding::fix(
                    "disk-low",
                    format!(
                        "The disk {volumes} is nearly full: {} MB free. The databases stop when it fills.",
                        (entry.disk.free_bytes + 500_000) / 1_000_000
                    ),
                    fix,
                );
                finding.component = Some(component);
                finding
            } else {
                let mut finding = Finding::ok(
                    "disk-ok",
                    format!("{} free on the disk {volumes}.", gigabytes(entry.disk.free_bytes)),
                );
                finding.component = Some(component);
                finding
            }
        })
        .collect()
}
