//! `pg_dump` and `pg_restore` (Node's `ee/Server/Backup/Postgres/PostgresTools.ts`): the ones on
//! this server, which of them fit a PostgreSQL server, how they connect to it, and running them.
//! The Enterprise image carries the tools of each PostgreSQL major it may meet.

use crate::backup_engine::said;
use ou_config::{EnvSource, PasswordFile, PostgresSettings};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::time::timeout;

/// The setting naming a folder of PostgreSQL client tools, before the image's own.
pub const BACKUP_POSTGRES_BIN_DIR_ENV: &str = "BACKUP_POSTGRES_BIN_DIR";

/// The majors looked for, oldest first.
const SEARCHED_MAJORS: std::ops::RangeInclusive<u32> = 12..=22;

/// How long a tool has to say its version.
const VERSION_TIMEOUT: Duration = Duration::from_secs(15);

/// What OneUptime's own queue holds is not restored with a backup, nor the incoming requests that
/// wait for a job of it, nor when each workflow with a schedule runs next, nor what a server
/// without Valkey keeps in its place, such as the pages under way: it has run since the backup was
/// made, and would run again. (Node kept it in Valkey, which a backup never held.)
const DUMP_WITHOUT_DATA_OF: [&str; 10] = [
    "--exclude-table-data=public.ou_jobs",
    "--exclude-table-data=public.ou_job_dead_letters",
    "--exclude-table-data=public.ou_job_list_items",
    "--exclude-table-data=public.ou_cron_leases",
    "--exclude-table-data=public.ou_incoming_request_lists",
    "--exclude-table-data=public.ou_incoming_requests",
    "--exclude-table-data=public.ou_kept_values",
    "--exclude-table-data=public.ou_kept_members",
    "--exclude-table-data=public.ou_copied_values",
    "--exclude-table-data=public.ou_workflow_schedules",
];

/// `pg_dump` and `pg_restore` of one version (`PostgresToolSet`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostgresToolSet {
    /// Their major version.
    pub major: u32,
    /// Their version: `16.4`.
    pub version: String,
    /// `pg_dump`.
    pub pg_dump: PathBuf,
    /// `pg_restore`.
    pub pg_restore: PathBuf,
}

/// `"pg_dump (PostgreSQL) 16.4 (Debian ...)"`: `(16, "16.4")`.
pub fn parse_postgres_tool_version(output: &str) -> Option<(u32, String)> {
    let (_, after) = output.split_once("(PostgreSQL)")?;
    let version = after.split_whitespace().next()?;
    let major: u32 = version.split('.').next()?.parse().ok()?;
    (major > 0).then(|| (major, version.to_string()))
}

/// `server_version_num` 150004: 15.
pub fn get_postgres_major(server_version_num: u32) -> u32 {
    server_version_num / 10_000
}

/// Where the tools are looked for, in turn: the folder the setting names, where Alpine and Debian
/// install each major, and the path.
pub fn candidate_postgres_bin_dirs(env: &EnvSource) -> Vec<PathBuf> {
    let named = env.get_non_empty(BACKUP_POSTGRES_BIN_DIR_ENV);
    let installed = SEARCHED_MAJORS.flat_map(|major| {
        [
            format!("/usr/libexec/postgresql{major}"),
            format!("/usr/lib/postgresql/{major}/bin"),
        ]
    });
    let on_the_path = env.get("PATH").map(std::env::split_paths);
    let mut seen = BTreeSet::new();
    named
        .into_iter()
        .chain(installed)
        .map(PathBuf::from)
        .chain(on_the_path.into_iter().flatten())
        .filter(|dir| !dir.as_os_str().is_empty() && seen.insert(dir.clone()))
        .collect()
}

/// What every tool starts from: where it is found, a locale and the library path - nothing else
/// of the server's environment.
fn tool_command(binary: &Path) -> Command {
    let mut command = Command::new(binary);
    // A run stopped (cancelled, or its worker shutting down) stops the tool with it.
    command
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .env_clear()
        .env("LANG", "C.UTF-8")
        .env("LC_ALL", "C.UTF-8");
    for name in ["PATH", "LD_LIBRARY_PATH", "HOME"] {
        command.envs(std::env::var_os(name).map(|value| (name, value)));
    }
    command
}

async fn version_of(binary: &Path) -> Option<(u32, String)> {
    let asked = tool_command(binary).arg("--version").output();
    let answer = timeout(VERSION_TIMEOUT, asked).await.ok()?.ok()?;
    parse_postgres_tool_version(&String::from_utf8_lossy(&answer.stdout))
}

/// Every set of tools on this server, one a major - the first found - oldest first.
pub async fn find_postgres_tool_sets(env: &EnvSource) -> Vec<PostgresToolSet> {
    let mut by_major: BTreeMap<u32, PostgresToolSet> = BTreeMap::new();
    for dir in candidate_postgres_bin_dirs(env) {
        let (pg_dump, pg_restore) = (dir.join("pg_dump"), dir.join("pg_restore"));
        if !pg_dump.is_file() || !pg_restore.is_file() {
            continue;
        }
        if let Some((major, version)) = version_of(&pg_dump).await {
            by_major.entry(major).or_insert(PostgresToolSet {
                major,
                version,
                pg_dump,
                pg_restore,
            });
        }
    }
    by_major.into_values().collect()
}

/// The tools for a server, and an archive: the oldest set at least as new as both. None is an
/// error that says which versions are here and what to do.
pub fn pick_postgres_tool_set(
    tool_sets: &[PostgresToolSet],
    server_major: u32,
    archive_major: u32,
) -> Result<PostgresToolSet, String> {
    let needed = server_major.max(archive_major);
    let fits = tool_sets.iter().find(|set| set.major >= needed);
    match (fits, tool_sets.last()) {
        (Some(set), _) => Ok(set.clone()),
        (None, None) => Err("pg_dump and pg_restore are not installed where OneUptime runs. The Enterprise image carries them; on another image, install the PostgreSQL client tools or set BACKUP_POSTGRES_BIN_DIR.".to_string()),
        (None, Some(newest)) => Err(format!("PostgreSQL {needed} needs pg_dump {needed} or newer, and the newest here is {}. Update OneUptime, or set BACKUP_POSTGRES_BIN_DIR to newer PostgreSQL client tools.", newest.version)),
    }
}

/// How the tools connect (`PostgresToolEnvironment`): the server, the user and the password as
/// libpq reads them, and TLS as OneUptime speaks it, its certificates in files only this process
/// may read, gone with this.
#[derive(Debug)]
pub struct PostgresToolEnvironment {
    variables: Vec<(&'static str, String)>,
    password_file: Option<PasswordFile>,
    certificates: Option<tempfile::TempDir>,
}

impl PostgresToolEnvironment {
    /// The one for the server `settings` name.
    pub fn new(settings: &PostgresSettings) -> Result<Self, String> {
        let mut made = Self {
            variables: vec![
                ("PGHOST", settings.host.clone()),
                ("PGPORT", settings.port.to_string()),
                ("PGUSER", settings.username.clone()),
                ("PGPASSWORD", settings.password.clone()),
                ("PGDATABASE", settings.database.clone()),
                ("PGAPPNAME", "oneuptime-backup".to_string()),
                ("PGCONNECT_TIMEOUT", "30".to_string()),
            ],
            password_file: None,
            certificates: None,
        };
        let Some(tls) = &settings.tls else {
            return Ok(made);
        };
        // The certificate checked when OneUptime checks it; only encrypted when it does not.
        let mode = if tls.verify { "verify-full" } else { "require" };
        made.variables.push(("PGSSLMODE", mode.to_string()));
        // Its folder is this user's alone (mode 0700), and so are the files in it.
        let folder = tempfile::Builder::new()
            .prefix("oneuptime-backup-tls-")
            .tempdir()
            .map_err(said)?;
        for (variable, pem) in [
            ("PGSSLROOTCERT", &tls.ca_pem),
            ("PGSSLCERT", &tls.cert_pem),
            ("PGSSLKEY", &tls.key_pem),
        ] {
            if let Some(pem) = pem {
                let file = folder.path().join(variable);
                write_private(&file, pem).map_err(said)?;
                made.variables
                    .push((variable, file.to_string_lossy().into_owned()));
            }
        }
        made.certificates = Some(folder);
        Ok(made)
    }

    /// The same, each tool with the password `file` holds as it starts.
    #[must_use]
    pub fn with_password_file(mut self, file: Option<&PasswordFile>) -> Self {
        self.password_file = file.cloned();
        self
    }

    /// The variables, as a tool that starts now reads them.
    pub fn variables(&self) -> Vec<(&'static str, String)> {
        let as_now = |(name, value): &(&'static str, String)| match &self.password_file {
            Some(file) if *name == "PGPASSWORD" => (*name, file.password()),
            _ => (*name, value.clone()),
        };
        self.variables.iter().map(as_now).collect()
    }
}

/// libpq refuses a key anyone else may read.
fn write_private(file: &Path, pem: &str) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    options.open(file)?.write_all(pem.as_bytes())
}

/// What a tool said of its failure: the line that is its own error (`pg_dump: error: ...`), or the
/// last it wrote.
pub fn summarize_tool_error(stderr: &str) -> String {
    let lines = || {
        stderr
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
    };
    let error = lines().find(|line| line.contains("error:") || line.contains("FATAL:"));
    let words = error.or_else(|| lines().next_back()).unwrap_or_default();
    words.chars().take(2000).collect()
}

/// Why a tool that exited with `status` stopped.
fn describe_exit(binary: &Path, status: std::process::ExitStatus, stderr: &[u8]) -> String {
    let tool = binary.file_name().unwrap_or_default().to_string_lossy();
    match summarize_tool_error(&String::from_utf8_lossy(stderr)) {
        words if words.is_empty() => format!("{tool} stopped ({status})"),
        words => words,
    }
}

/// Runs a tool to its end, and answers what it wrote.
pub async fn run_postgres_tool(
    binary: &Path,
    args: &[&str],
    environment: &PostgresToolEnvironment,
) -> Result<Vec<u8>, String> {
    let run = tool_command(binary)
        .envs(environment.variables())
        .args(args)
        .output();
    let output = run
        .await
        .map_err(|err| format!("{}: {err}", binary.display()))?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(describe_exit(binary, output.status, &output.stderr))
    }
}

/// Dumps the database into the file `to`, a custom-format archive, never through memory. Answers
/// its size and its SHA-256.
pub async fn dump_to_file(
    pg_dump: &Path,
    to: &Path,
    environment: &PostgresToolEnvironment,
) -> Result<(u64, String), String> {
    let file = std::fs::File::create(to).map_err(said)?;
    let started = tool_command(pg_dump)
        .envs(environment.variables())
        .args(["--format=custom", "--compress=6", "--no-password"])
        // Waiting on a lock longer than five minutes, it gives up rather than hold the backup.
        .arg("--lock-wait-timeout=300000")
        .args(DUMP_WITHOUT_DATA_OF)
        // Into the file, not through memory: `output()` would take the dump in.
        .stdout(file)
        .stderr(Stdio::piped())
        .spawn();
    let output = match started {
        Ok(child) => child.wait_with_output().await,
        Err(err) => Err(err),
    }
    .map_err(|err| format!("{}: {err}", pg_dump.display()))?;
    if !output.status.success() {
        return Err(describe_exit(pg_dump, output.status, &output.stderr));
    }
    let written = file_sha256(to).await?;
    if written.0 == 0 {
        return Err("pg_dump wrote nothing".to_string());
    }
    Ok(written)
}

/// A file's size and SHA-256, in hexadecimal, read a little at a time.
pub async fn file_sha256(path: &Path) -> Result<(u64, String), String> {
    let read = async {
        let mut file = tokio::fs::File::open(path).await?;
        let mut hasher = Sha256::new();
        let mut size = 0;
        let mut buffer = vec![0u8; 1024 * 1024];
        loop {
            let count = file.read(&mut buffer).await?;
            if count == 0 {
                return Ok::<_, std::io::Error>((size, hex::encode(hasher.finalize())));
            }
            hasher.update(&buffer[..count]);
            size += count as u64;
        }
    };
    read.await
        .map_err(|err| format!("{}: {err}", path.display()))
}

/// Whether `pg_restore` reads the archive at `dump`: how many entries its contents list
/// (`verify`).
pub async fn verify_dump(
    pg_restore: &Path,
    dump: &Path,
    environment: &PostgresToolEnvironment,
) -> Result<usize, String> {
    let args = ["--list", &dump.to_string_lossy()];
    let listed = run_postgres_tool(pg_restore, &args, environment).await?;
    let entries = String::from_utf8_lossy(&listed)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with(';'))
        .count();
    match entries {
        0 => Err("pg_restore finds nothing in the dump".to_string()),
        entries => Ok(entries),
    }
}

/// Restores the archive at `dump` into `database`, a new, empty one: with no owner and no
/// privileges of the backup's own (the restored database belongs to OneUptime's user), stopping
/// at the first error.
pub async fn restore_dump(
    pg_restore: &Path,
    dump: &Path,
    database: &str,
    environment: &PostgresToolEnvironment,
) -> Result<(), String> {
    let args = [
        &format!("--dbname={database}"),
        "--no-password",
        "--no-owner",
        "--no-acl",
        "--no-comments",
        "--no-publications",
        "--no-subscriptions",
        "--no-security-labels",
        "--exit-on-error",
        &dump.to_string_lossy(),
    ];
    run_postgres_tool(pg_restore, &args, environment)
        .await
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_config::PostgresTls;
    use std::os::unix::fs::PermissionsExt as _;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn tool(dir: &Path, name: &str, script: &str) -> std::io::Result<PathBuf> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n"))?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
        Ok(path)
    }

    fn settings(tls: Option<PostgresTls>) -> PostgresSettings {
        let env = EnvSource::from_pairs([
            ("DATABASE_HOST", "db.acme.test"),
            ("DATABASE_PORT", "6543"),
            ("DATABASE_USERNAME", "oneuptime"),
            ("DATABASE_PASSWORD", "p@ss"),
            ("DATABASE_NAME", "oneuptimedb"),
        ]);
        PostgresSettings {
            tls,
            ..ou_config::DatastoreConfig::from_env(&env).postgres
        }
    }

    #[test]
    fn versions_are_read_as_the_tools_say_them() {
        for (said, version) in [
            (
                "pg_dump (PostgreSQL) 16.4 (Debian 16.4-1)",
                Some((16, "16.4".to_string())),
            ),
            ("pg_restore (PostgreSQL) 18beta1", None),
            ("pg_dump (PostgreSQL) 0.1", None),
            ("pg_dump (PostgreSQL)", None),
            ("another tool", None),
        ] {
            assert_eq!(parse_postgres_tool_version(said), version);
        }
        assert_eq!(get_postgres_major(150_004), 15);
        assert_eq!(
            summarize_tool_error("pg_dump: warning\npg_dump: error: no such host\nmore\n"),
            "pg_dump: error: no such host"
        );
        assert_eq!(summarize_tool_error(" one \n two \n\n"), "two");
        assert_eq!(summarize_tool_error(""), "");
    }

    #[tokio::test]
    async fn the_oldest_tools_new_enough_for_the_server_are_picked() -> TestResult {
        let dir = tempfile::TempDir::new()?;
        let named = dir.path().join("named");
        let on_the_path = dir.path().join("path");
        for (folder, version) in [(&named, "97.2"), (&on_the_path, "98.1")] {
            let says = format!("echo 'pg_dump (PostgreSQL) {version}'");
            tool(folder, "pg_dump", &says)?;
            tool(folder, "pg_restore", &says)?;
        }
        // One without its pair, one that says nothing, and a second set of a major found already.
        tool(&dir.path().join("half"), "pg_dump", "")?;
        for name in ["pg_dump", "pg_restore"] {
            tool(&dir.path().join("mute"), name, "exit 1")?;
            tool(&dir.path().join("again"), name, "echo '(PostgreSQL) 98.9'")?;
        }
        let path = ["", "half", "mute", "path", "again"]
            .map(|name| {
                if name.is_empty() {
                    String::new()
                } else {
                    dir.path().join(name).to_string_lossy().into_owned()
                }
            })
            .join(":");
        let env = EnvSource::from_pairs([
            (
                BACKUP_POSTGRES_BIN_DIR_ENV,
                named.to_string_lossy().into_owned(),
            ),
            ("PATH", path),
        ]);
        let dirs = candidate_postgres_bin_dirs(&env);
        assert_eq!(dirs[0], named);
        assert_eq!(dirs[1], PathBuf::from("/usr/libexec/postgresql12"));
        assert_eq!(dirs[4], PathBuf::from("/usr/lib/postgresql/13/bin"));
        assert_eq!(dirs.len(), 1 + 22 + 4);
        let sets = find_postgres_tool_sets(&env).await;
        let versions: Vec<&str> = sets.iter().map(|set| set.version.as_str()).collect();
        assert_eq!(versions[versions.len() - 2..], ["97.2", "98.1"]);
        for (server, archive, picked) in [(90, 0, "97.2"), (97, 98, "98.1")] {
            let set = pick_postgres_tool_set(&sets, server, archive)?;
            assert_eq!(set.version, picked);
        }
        assert_eq!(
            pick_postgres_tool_set(&sets, 99, 0),
            Err("PostgreSQL 99 needs pg_dump 99 or newer, and the newest here is 98.1. Update OneUptime, or set BACKUP_POSTGRES_BIN_DIR to newer PostgreSQL client tools.".to_string())
        );
        assert!(pick_postgres_tool_set(&[], 15, 0)
            .is_err_and(|err| err.starts_with("pg_dump and pg_restore are not installed")));
        Ok(())
    }

    #[test]
    fn the_tools_connect_as_oneuptime_does() -> TestResult {
        let plain = PostgresToolEnvironment::new(&settings(None))?;
        let expected = [
            ("PGHOST", "db.acme.test"),
            ("PGPORT", "6543"),
            ("PGUSER", "oneuptime"),
            ("PGPASSWORD", "p@ss"),
            ("PGDATABASE", "oneuptimedb"),
            ("PGAPPNAME", "oneuptime-backup"),
            ("PGCONNECT_TIMEOUT", "30"),
        ];
        assert_eq!(
            plain.variables(),
            expected.map(|(name, value)| (name, value.to_string()))
        );

        let tls = PostgresTls {
            ca_pem: Some("the CA".to_string()),
            cert_pem: None,
            key_pem: Some("the key".to_string()),
            verify: true,
        };
        let checked = PostgresToolEnvironment::new(&settings(Some(tls.clone())))?;
        let read = |environment: &PostgresToolEnvironment, name: &str| {
            let mut variables = environment.variables().into_iter();
            variables
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value)
        };
        assert_eq!(read(&checked, "PGSSLMODE").as_deref(), Some("verify-full"));
        assert_eq!(read(&checked, "PGSSLCERT"), None);
        let key = read(&checked, "PGSSLKEY").ok_or("a key")?;
        assert_eq!(std::fs::read_to_string(&key)?, "the key");
        assert_eq!(std::fs::metadata(&key)?.permissions().mode() & 0o777, 0o600);
        let ca = read(&checked, "PGSSLROOTCERT").ok_or("a CA")?;
        assert_eq!(std::fs::read_to_string(&ca)?, "the CA");
        // The certificates go with it.
        drop(checked);
        assert!(!Path::new(&key).exists());

        let unchecked = PostgresToolEnvironment::new(&settings(Some(PostgresTls {
            verify: false,
            ..tls
        })))?;
        assert_eq!(read(&unchecked, "PGSSLMODE").as_deref(), Some("require"));
        Ok(())
    }

    /// A restore reads its backup for a while before `pg_restore` starts.
    #[test]
    fn each_tool_gets_the_password_its_file_holds_as_it_starts() -> TestResult {
        let dir = tempfile::TempDir::new()?;
        let file = dir.path().join("password");
        std::fs::write(&file, "before")?;
        let path = file.to_string_lossy();
        let mut env = EnvSource::from_pairs([("DATABASE_PASSWORD_FILE", path.as_ref())]);
        env.expand_secret_files()?;
        let environment = PostgresToolEnvironment::new(&settings(None))?
            .with_password_file(env.database_password_file());
        for password in ["before", "after"] {
            std::fs::write(&file, password)?;
            let variables = environment.variables();
            assert_eq!(variables.len(), 7);
            assert_eq!(variables[3], ("PGPASSWORD", password.to_string()));
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_tool_that_fails_says_why_in_its_own_words() -> TestResult {
        let dir = tempfile::TempDir::new()?;
        let environment = PostgresToolEnvironment::new(&settings(None))?;
        let dump = dir.path().join("dump");
        let refusing = tool(
            dir.path(),
            "refusing",
            "echo 'x: error: no pg_hba.conf entry' >&2; exit 1",
        )?;
        let mute = tool(dir.path(), "mute", "exit 3")?;
        let empty = tool(dir.path(), "empty", "exit 0")?;
        let gone = dir.path().join("gone");
        for (binary, said) in [
            (&refusing, "x: error: no pg_hba.conf entry"),
            (&mute, "mute stopped (exit status: 3)"),
            (&empty, "pg_dump wrote nothing"),
        ] {
            let dumped = dump_to_file(binary, &dump, &environment).await;
            assert_eq!(dumped, Err(said.to_string()));
        }
        assert!(dump_to_file(&gone, &dump, &environment)
            .await
            .is_err_and(|err| err.contains("gone: No such file")));
        assert!(dump_to_file(&empty, &gone.join("dump"), &environment)
            .await
            .is_err_and(|err| err.contains("No such file")));
        assert!(file_sha256(&gone)
            .await
            .is_err_and(|err| err.contains("gone: No such file")));
        for (binary, said) in [
            (&refusing, "x: error: no pg_hba.conf entry"),
            (&empty, "pg_restore finds nothing in the dump"),
        ] {
            let verified = verify_dump(binary, &dump, &environment).await;
            assert_eq!(verified, Err(said.to_string()));
        }
        assert!(restore_dump(&gone, &dump, "d", &environment).await.is_err());

        // What it is given: the whole of its environment, and OneUptime's own queue left out.
        let telling = tool(dir.path(), "telling", "echo \"$@\"; env | sort")?;
        let (size, sha256) = dump_to_file(&telling, &dump, &environment).await?;
        let told = std::fs::read_to_string(&dump)?;
        assert_eq!(size as usize, told.len());
        assert_eq!(sha256, hex::encode(Sha256::digest(told.as_bytes())));
        assert!(told.starts_with("--format=custom --compress=6 --no-password --lock-wait-timeout=300000 --exclude-table-data=public.ou_jobs "), "{told}");
        assert!(told.contains("\nPGUSER=oneuptime\n"));
        assert!(!told.contains("CARGO"), "{told}");
        assert_eq!(
            verify_dump(&telling, &dump, &environment).await?,
            told_lines(&told)
        );
        restore_dump(&telling, &dump, "into", &environment).await?;
        Ok(())
    }

    /// How many lines a tool that lists its environment writes.
    fn told_lines(told: &str) -> usize {
        told.lines().count()
    }
}
