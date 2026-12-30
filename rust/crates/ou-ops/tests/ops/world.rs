//! A fake server for backup and restore: docker, PostgreSQL's tools and
//! ClickHouse answer as on a working install, unless a test says otherwise;
//! or, with real tools, everything but docker runs for real.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use ou_ops::install::Context;
use ou_ops::runner::{Command, Finished, Input, Output, Runner, SystemRunner};

/// `df -Pk` of a roomy disk.
pub const ROOMY_DF: &str = "Filesystem 1024-blocks Used Available Capacity Mounted\n/dev/sda1 100000000 1000000 99000000 1% /\n";

/// A table's `SHOW CREATE TABLE`.
pub const DDL: &str =
    "CREATE TABLE oneuptime.Monitor\n(\n    `id` UInt64\n)\nENGINE = MergeTree\nORDER BY id";

/// Answers given instead of the fake server's.
pub type Overrides<'a> = Vec<(&'a str, Finished)>;

/// Settings of the process's environment.
pub type Process<'a> = &'a [(&'a str, &'a str)];

/// The runner of the fake server.
#[derive(Debug, Default)]
pub struct World {
    /// Answers given instead, to commands whose shown form holds the text,
    /// with what they read after ` <<< `; `#2 text` from the second on.
    pub overrides: Vec<(String, Finished)>,
    /// Runs what is not docker for real.
    pub real: bool,
    /// Every command run, as shown.
    pub seen: RefCell<Vec<String>>,
    /// How many commands each override has matched.
    pub counts: RefCell<HashMap<String, usize>>,
}

impl World {
    pub fn with(overrides: &[(&str, Finished)]) -> Self {
        Self {
            overrides: overrides
                .iter()
                .map(|(part, finished)| (part.to_string(), finished.clone()))
                .collect(),
            ..Self::default()
        }
    }

    pub fn real(overrides: &[(&str, Finished)]) -> Self {
        Self {
            real: true,
            ..Self::with(overrides)
        }
    }

    pub fn ran(&self, part: &str) -> usize {
        self.seen
            .borrow()
            .iter()
            .filter(|shown| shown.contains(part))
            .count()
    }
}

pub fn ok(stdout: &str) -> Finished {
    Finished::exited(0, stdout)
}

pub fn failed(status: i32, stderr: &str) -> Finished {
    Finished {
        stderr: stderr.to_string(),
        ..Finished::exited(status, "")
    }
}

/// The file a dump command writes: its `--file=`, out of Docker's mount. None for `-`, its own
/// output.
fn dump_file_of(command: &Command) -> Option<PathBuf> {
    let file = command
        .args
        .iter()
        .find_map(|arg| arg.strip_prefix("--file="))
        .filter(|file| *file != "-")?;
    let volume = command.args.iter().find_map(|arg| {
        arg.strip_prefix("--volume=")?
            .strip_suffix(":/var/lib/postgresql/data")
    });
    match (file.strip_prefix("/var/lib/postgresql/data/"), volume) {
        (Some(name), Some(volume)) => Some(Path::new(volume).join(name)),
        _ => Some(PathBuf::from(file)),
    }
}

fn fake(command: &Command) -> Finished {
    let shown = command.shown();
    if let Some(file) = dump_file_of(command) {
        let _ = fs::write(file, "PGDMP fake dump");
    }
    if let Output::File(path) = &command.stdout {
        let contents = if shown.contains("SHOW CREATE TABLE") {
            DDL
        } else if shown.contains("create_table_query") {
            "CREATE MATERIALIZED VIEW oneuptime.MonitorView TO oneuptime.Monitor AS SELECT 1;\n"
        } else {
            "rows"
        };
        let _ = fs::write(path, contents);
    }
    let answers: [(&str, &str); 15] = [
        ("pg_roles", "true|UTF8|0|true|postgres"),
        ("pg_database_size", "123456\n"),
        ("SELECT NOT EXISTS", "true"),
        ("count(*) FROM \"Project\"", "2\n"),
        ("ps --all --quiet app", "abcdef012345\n"),
        (
            "docker inspect",
            "[{\"State\":{\"Running\":true},\"Config\":{\"Env\":[\"APP_VERSION=18.7.0\"]}}]\n",
        ),
        ("ps --services", "app\npostgres\ningress\n"),
        ("SELECT name, engine FROM system.tables", "Monitor\tMergeTree\nLog\tReplicatedMergeTree\nDist\tDistributed\n.inner\tMergeTree\nSecurityUserVaultV1\tMergeTree\n\n"),
        ("sum(data_uncompressed_bytes)", "1000\n"),
        ("engine = 'MaterializedView' ORDER BY name FORMAT TSV", "MonitorView\n"),
        ("generateUUIDv4", "123e4567-e89b-12d3-a456-426614174000\n"),
        ("docker ps --all", "leftover1\n"),
        ("df -Pk", ROOMY_DF),
        ("valkey sh -s", "3\n"),
        ("system.databases", "1\n"),
    ];
    let stdout = answers
        .iter()
        .find(|(part, _)| shown.contains(part))
        .map_or("", |(_, stdout)| stdout);
    let stdout = if shown.contains("system.databases") && shown.contains("_restore_") {
        "0\n"
    } else {
        stdout
    };
    ok(stdout)
}

impl Runner for World {
    fn run(&self, command: &Command) -> Finished {
        let shown = command.shown();
        self.seen.borrow_mut().push(shown.clone());
        let full = match &command.stdin {
            Input::Bytes(bytes) => format!("{shown} <<< {}", String::from_utf8_lossy(bytes)),
            _ => shown.clone(),
        };
        let mut counts = self.counts.borrow_mut();
        let mut matches = |part: &str| {
            let (from, text) = part
                .strip_prefix('#')
                .and_then(|rest| rest.split_once(' '))
                .and_then(|(n, text)| Some((n.parse::<usize>().ok()?, text)))
                .unwrap_or((1, part));
            if !full.contains(text) {
                return false;
            }
            let count = counts.entry(part.to_string()).or_insert(0);
            *count += 1;
            *count >= from
        };
        if let Some((_, finished)) = self.overrides.iter().find(|(part, _)| matches(part)) {
            return finished.clone();
        }
        if self.real && command.program != "docker" {
            return SystemRunner.run(command);
        }
        fake(command)
    }
}

/// Noon of the day the tests are dated.
pub fn noon() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 12, 12, 0, 0)
        .single()
        .unwrap_or_default()
}

fn no_pause(_: Duration) {}

/// A context with this runner, at noon, with only these settings in the environment.
pub fn context<'a>(runner: &'a dyn Runner, process: &[(&str, &str)]) -> Context<'a> {
    let process: HashMap<String, String> = process
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
    Context {
        runner,
        now: noon(),
        process,
        pause: &no_pause,
    }
}

/// PostgreSQL's tools for the tests that run them, from OU_TEST_PG_TOOLS;
/// `None` to skip, unless the services are required.
pub fn pg_tools() -> Result<Option<PathBuf>, String> {
    match std::env::var("OU_TEST_PG_TOOLS") {
        Ok(folder) if !folder.is_empty() => Ok(Some(PathBuf::from(folder))),
        _ if ou_testkit::services_required() => {
            Err("OU_TEST_PG_TOOLS names no folder of pg_dump, pg_restore and psql".to_string())
        }
        _ => Ok(None),
    }
}
