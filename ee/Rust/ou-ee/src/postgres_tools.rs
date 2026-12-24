//! `pg_dump` and `pg_restore` (Node's `ee/Server/Backup/Postgres/PostgresTools.ts`): the ones on
//! this server, which of them fit a PostgreSQL server, how they connect to it, and running them.
//! An archive goes from one, or to the other, through a pipe: this server has no copy of it, so
//! it needs no room for one. The Enterprise image carries the tools of each PostgreSQL major it
//! may meet.

use crate::backup_engine::said;
use bytes::Bytes;
use futures::stream::{self, BoxStream};
use futures::{StreamExt, TryStreamExt};
use ou_config::{EnvSource, PasswordFile, PostgresSettings};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStderr, ChildStdout, Command};
use tokio::task::JoinHandle;
use tokio::time::timeout;

/// The setting naming a folder of PostgreSQL client tools, before the image's own.
pub const BACKUP_POSTGRES_BIN_DIR_ENV: &str = "BACKUP_POSTGRES_BIN_DIR";

/// The majors looked for, oldest first.
const SEARCHED_MAJORS: std::ops::RangeInclusive<u32> = 12..=22;

/// How long a tool has to say its version.
const VERSION_TIMEOUT: Duration = Duration::from_secs(15);

/// What OneUptime's own queue holds is not restored with a backup, nor the incoming requests that
/// wait for a job of it, nor when each workflow with a schedule runs next, nor how far
/// telemetry is stored, nor who still has to get an email to all users, nor what the server keeps
/// of its work under way, such as the pages: it has run since the backup was made, and would run
/// again. (Node kept it in Valkey, which a backup never held.)
const DUMP_WITHOUT_DATA_OF: [&str; 13] = [
    "--exclude-table-data=public.ou_jobs",
    "--exclude-table-data=public.ou_job_dead_letters",
    "--exclude-table-data=public.ou_job_list_items",
    "--exclude-table-data=public.ou_cron_leases",
    "--exclude-table-data=public.ou_incoming_request_lists",
    "--exclude-table-data=public.ou_incoming_requests",
    "--exclude-table-data=public.ou_kept_values",
    "--exclude-table-data=public.ou_kept_members",
    "--exclude-table-data=public.ou_copied_values",
    "--exclude-table-data=public.ou_waiting_telemetry",
    "--exclude-table-data=public.ou_stored_telemetry",
    "--exclude-table-data=public.ou_workflow_schedules",
    "--exclude-table-data=public.ou_emails_to_all_users_readers",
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

/// A dump as `pg_dump` writes it, a custom-format archive: read a part at a time, so that it is
/// never whole on this server, neither in its memory nor on its disk. `pg_dump` stops with it.
#[derive(Debug)]
pub struct PostgresDump<'a> {
    pg_dump: &'a Path,
    child: Child,
    output: ChildStdout,
    /// What it says of a failure, until it has stopped.
    errors: Option<JoinHandle<Vec<u8>>>,
    hasher: Sha256,
    written: &'a AtomicU64,
}

/// What a tool says of its failure: read as it comes, or a full pipe would stop the tool.
async fn read_errors(mut from: ChildStderr) -> Vec<u8> {
    let mut errors = Vec::new();
    // What of it arrives says enough.
    let _ = from.read_to_end(&mut errors).await;
    errors
}

impl<'a> PostgresDump<'a> {
    /// Starts `pg_dump` of the database `environment` names. How many bytes it wrote so far is
    /// in `written`.
    pub fn start(
        pg_dump: &'a Path,
        environment: &PostgresToolEnvironment,
        written: &'a AtomicU64,
    ) -> Result<Self, String> {
        let started = tool_command(pg_dump)
            .envs(environment.variables())
            .args(["--format=custom", "--compress=6", "--no-password"])
            // Waiting on a lock longer than five minutes, it gives up rather than hold the backup.
            .arg("--lock-wait-timeout=300000")
            .args(DUMP_WITHOUT_DATA_OF)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        let mut child = started.map_err(|err| format!("{}: {err}", pg_dump.display()))?;
        let output = child.stdout.take().ok_or("pg_dump has no output")?;
        let errors = child
            .stderr
            .take()
            .map(|from| tokio::spawn(read_errors(from)));
        Ok(Self {
            pg_dump,
            child,
            output,
            errors,
            hasher: Sha256::new(),
            written,
        })
    }

    /// The dump in parts of `size` bytes, but for the last. Where `pg_dump` fails there is its
    /// error in place of the last part, so half a dump is never taken for a whole one.
    pub fn parts(&mut self, size: usize) -> BoxStream<'_, Result<Vec<u8>, String>> {
        let parts = stream::try_unfold(self, move |dump| async move {
            let part = dump.next_part(size).await?;
            Ok::<_, String>((!part.is_empty()).then_some((part, dump)))
        });
        parts.boxed()
    }

    /// The next `size` bytes: fewer at the end, and none after it.
    async fn next_part(&mut self, size: usize) -> Result<Vec<u8>, String> {
        let mut part = Vec::with_capacity(size);
        while part.len() < size {
            let so_far = part.len();
            let mut rest = (&mut self.output).take((size - so_far) as u64);
            if rest.read_buf(&mut part).await.map_err(said)? == 0 {
                self.check_end().await?;
                break;
            }
            self.hasher.update(&part[so_far..]);
            let more = (part.len() - so_far) as u64;
            self.written.fetch_add(more, Ordering::Relaxed);
        }
        Ok(part)
    }

    /// Whether `pg_dump`, which writes no more, wrote all there is.
    async fn check_end(&mut self) -> Result<(), String> {
        let Some(errors) = self.errors.take() else {
            return Ok(());
        };
        let errors = errors.await.unwrap_or_default();
        let status = self.child.wait().await.map_err(said)?;
        if !status.success() {
            return Err(describe_exit(self.pg_dump, status, &errors));
        }
        if self.written.load(Ordering::Relaxed) == 0 {
            return Err("pg_dump wrote nothing".to_string());
        }
        Ok(())
    }

    /// The SHA-256 of what was read of it, in hexadecimal.
    pub fn sha256(self) -> String {
        hex::encode(self.hasher.finalize())
    }
}

/// Runs `pg_restore` over `archive`, handed to it as it comes, until it reads no more of it.
/// Answers what it wrote.
async fn read_archive(
    pg_restore: &Path,
    args: &[&str],
    archive: &mut BoxStream<'_, Result<Bytes, String>>,
    environment: &PostgresToolEnvironment,
) -> Result<Vec<u8>, String> {
    let named = |err: std::io::Error| format!("{}: {err}", pg_restore.display());
    let mut child = tool_command(pg_restore)
        .envs(environment.variables())
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(named)?;
    let mut input = child.stdin.take().ok_or("pg_restore takes no input")?;
    let handed_over = async move {
        while let Some(chunk) = archive.try_next().await? {
            // It has read what it needs, or stopped: how it ended says which.
            if input.write_all(&chunk).await.is_err() {
                break;
            }
        }
        Ok::<(), String>(())
    };
    let (handed_over, ended) = tokio::join!(handed_over, child.wait_with_output());
    handed_over?;
    let Output {
        status,
        stdout,
        stderr,
    } = ended.map_err(named)?;
    if status.success() {
        Ok(stdout)
    } else {
        Err(describe_exit(pg_restore, status, &stderr))
    }
}

/// Whether `pg_restore` reads `archive`: how many entries its contents list
/// (`readArchiveContents`). They are at its start, and no more than that is read.
pub async fn list_archive(
    pg_restore: &Path,
    mut archive: BoxStream<'_, Result<Bytes, String>>,
    environment: &PostgresToolEnvironment,
) -> Result<usize, String> {
    let listed = read_archive(pg_restore, &["--list"], &mut archive, environment).await?;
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

/// Restores `archive` into `database`, a new, empty one: with no owner and no privileges of the
/// backup's own (the restored database belongs to OneUptime's user), stopping at the first error
/// (`restoreInto`). How many bytes of it were read so far is in `read`. Answers its SHA-256: only
/// now is it known whether the archive is the one that was written.
pub async fn restore_archive(
    pg_restore: &Path,
    archive: BoxStream<'_, Result<Bytes, String>>,
    database: &str,
    environment: &PostgresToolEnvironment,
    read: &AtomicU64,
) -> Result<String, String> {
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
    ];
    let mut hasher = Sha256::new();
    let mut archive = archive
        .inspect_ok(|chunk| {
            hasher.update(chunk);
            read.fetch_add(chunk.len() as u64, Ordering::Relaxed);
        })
        .boxed();
    read_archive(pg_restore, &args, &mut archive, environment).await?;
    // What pg_restore had no need to read is part of the archive, too.
    while archive.try_next().await?.is_some() {}
    drop(archive);
    Ok(hex::encode(hasher.finalize()))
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

    /// `archive`, as a storage sends it: in two pieces.
    fn sent(archive: &[u8]) -> BoxStream<'static, Result<Bytes, String>> {
        let (start, rest) = archive.split_at(archive.len() / 2);
        stream::iter([start, rest].map(|piece| Ok(Bytes::copy_from_slice(piece)))).boxed()
    }

    /// What `pg_dump` writes, in parts of `size` bytes, and its SHA-256.
    async fn dump_of(
        pg_dump: &Path,
        environment: &PostgresToolEnvironment,
        size: usize,
    ) -> Result<(Vec<Vec<u8>>, String), String> {
        let written = AtomicU64::new(0);
        let mut dump = PostgresDump::start(pg_dump, environment, &written)?;
        let parts: Vec<Vec<u8>> = dump.parts(size).try_collect().await?;
        let in_all: usize = parts.iter().map(Vec::len).sum();
        assert_eq!(written.load(Ordering::Relaxed), in_all as u64);
        Ok((parts, dump.sha256()))
    }

    #[tokio::test]
    async fn a_tool_that_fails_says_why_in_its_own_words() -> TestResult {
        let dir = tempfile::TempDir::new()?;
        let environment = PostgresToolEnvironment::new(&settings(None))?;
        let refusing = tool(
            dir.path(),
            "refusing",
            "echo 'x: error: no pg_hba.conf entry' >&2; exit 1",
        )?;
        let mute = tool(dir.path(), "mute", "exit 3")?;
        let empty = tool(dir.path(), "empty", "exit 0")?;
        // It wrote what looks like a dump until something went wrong.
        let breaking = "printf 'PGDMP half'; echo 'x: error: it broke' >&2; exit 1";
        let breaking = tool(dir.path(), "breaking", breaking)?;
        let gone = dir.path().join("gone");
        for (binary, said) in [
            (&refusing, "x: error: no pg_hba.conf entry"),
            (&mute, "mute stopped (exit status: 3)"),
            (&empty, "pg_dump wrote nothing"),
            (&breaking, "x: error: it broke"),
        ] {
            let dumped = dump_of(binary, &environment, 5).await;
            assert_eq!(dumped, Err(said.to_string()));
        }
        let dumped = dump_of(&gone, &environment, 5).await;
        assert!(dumped.is_err_and(|err| err.contains("gone: No such file")));

        for (binary, said) in [
            (&refusing, "x: error: no pg_hba.conf entry"),
            (&empty, "pg_restore finds nothing in the dump"),
        ] {
            let listed = list_archive(binary, sent(b"PGDMP a"), &environment).await;
            assert_eq!(listed, Err(said.to_string()));
        }
        let read = AtomicU64::new(0);
        let restored = restore_archive(&gone, sent(b"PGDMP a"), "d", &environment, &read).await;
        assert!(restored.is_err_and(|err| err.contains("gone: No such file")));
        // Where the storage stopped sending, that is why, not what pg_restore makes of it.
        let reading = "cat >/dev/null; echo 'x: error: unexpected end of file' >&2; exit 1";
        let reading = tool(dir.path(), "reading", reading)?;
        let cut_off = [Ok(Bytes::from("PGDMP")), Err("it stopped".to_string())];
        let cut_off = stream::iter(cut_off).boxed();
        let restored = restore_archive(&reading, cut_off, "d", &environment, &read).await;
        assert_eq!(restored, Err("it stopped".to_string()));
        Ok(())
    }

    #[tokio::test]
    async fn an_archive_goes_through_the_tools_piece_by_piece() -> TestResult {
        let dir = tempfile::TempDir::new()?;
        let environment = PostgresToolEnvironment::new(&settings(None))?;
        // What pg_dump is given: the whole of its environment, and OneUptime's own queue left out.
        let telling = tool(dir.path(), "telling", "echo \"$@\"; env | sort")?;
        let (parts, sha256) = dump_of(&telling, &environment, 100).await?;
        let (last, others) = parts.split_last().ok_or("no parts")?;
        assert!(others.iter().all(|part| part.len() == 100));
        assert!((1..=100).contains(&last.len()));
        let told = String::from_utf8(parts.concat())?;
        assert_eq!(sha256, hex::encode(Sha256::digest(told.as_bytes())));
        assert!(told.starts_with("--format=custom --compress=6 --no-password --lock-wait-timeout=300000 --exclude-table-data=public.ou_jobs "), "{told}");
        assert!(told.contains("\nPGUSER=oneuptime\n"));
        assert!(!told.contains("CARGO"), "{told}");

        // pg_restore reads no further than the contents to list them.
        let archive = vec![b'x'; 1024 * 1024];
        let listing =
            "head -c 5 >/dev/null; echo '; Archive'; echo; echo '1; TABLE'; echo '2; DATA'";
        let listing = tool(dir.path(), "listing", listing)?;
        assert_eq!(
            list_archive(&listing, sent(&archive), &environment).await?,
            2
        );
        // A restore answers the checksum of the whole archive, whether pg_restore needs all of it
        // or not.
        let copying = "cat > \"$0.archive\"; echo \"$@\" > \"$0.arguments\"";
        let copying = tool(dir.path(), "copying", copying)?;
        for pg_restore in [&listing, &copying] {
            let read = AtomicU64::new(0);
            let restored =
                restore_archive(pg_restore, sent(&archive), "into", &environment, &read).await?;
            assert_eq!(restored, hex::encode(Sha256::digest(&archive)));
            assert_eq!(read.into_inner(), archive.len() as u64);
        }
        assert!(std::fs::read(dir.path().join("copying.archive"))? == archive);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("copying.arguments"))?,
            "--dbname=into --no-password --no-owner --no-acl --no-comments --no-publications --no-subscriptions --no-security-labels --exit-on-error\n"
        );
        Ok(())
    }
}
