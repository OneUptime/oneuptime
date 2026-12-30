//! ClickHouse, as backup.sh and restore.sh export and restore it
//! (Scripts/Install/BackupClickhouse.sh): each table that holds rows, as
//! its `SHOW CREATE TABLE` (`<table>.ddl`) and its rows in ClickHouse's
//! Native format (`<table>.native`). Asked through `docker compose exec
//! clickhouse clickhouse-client`, as the scripts ask it, or at a URL of
//! ClickHouse's HTTP interface (`--clickhouse-url`).

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use reqwest::redirect::Policy;

use crate::compose::{compose, words};
use crate::console::Console;
use crate::dumps::{day_of_month, disk_space, human_size};
use crate::files::{
    create_private_dir_all, create_private_file, write_file_atomically, PRIVATE_MODE,
};
use crate::install::Install;
use crate::runner::{Command, Finished, Input, Output, Runner};
use crate::settings::Environment;

/// Security Events' vaults, never saved nor restored.
pub const EXCLUDED_TABLES: [&str; 4] = [
    "SecurityAddressVaultV1Local",
    "SecurityAddressVaultV1",
    "SecurityUserVaultV1Local",
    "SecurityUserVaultV1",
];

/// The settings an export's rows are inserted with.
const INSERT_SETTINGS: [(&str, &str); 3] = [
    ("deduplicate_insert", "disable"),
    ("max_partitions_per_insert_block", "0"),
    ("async_insert", "0"),
];

/// How ClickHouse is asked.
#[derive(Clone, PartialEq, Eq)]
pub enum ClickHouse {
    /// `docker compose exec -T clickhouse clickhouse-client`, in the install's folder.
    Compose {
        /// The install's folder.
        folder: PathBuf,
        /// config.env's settings, for Compose.
        env: Vec<(String, String)>,
        /// CLICKHOUSE_USER.
        user: String,
        /// CLICKHOUSE_PASSWORD.
        password: String,
    },
    /// ClickHouse's HTTP interface.
    Http {
        /// `http://127.0.0.1:8123`.
        url: String,
        /// Who asks.
        user: String,
        /// Their password.
        password: String,
    },
}

impl fmt::Debug for ClickHouse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Compose { folder, user, .. } => f
                .debug_struct("ClickHouse::Compose")
                .field("folder", folder)
                .field("user", user)
                .field("password", &"[REDACTED]")
                .finish(),
            Self::Http { url, user, .. } => f
                .debug_struct("ClickHouse::Http")
                .field("url", url)
                .field("user", user)
                .field("password", &"[REDACTED]")
                .finish(),
        }
    }
}

/// Strips any embedded `user:pass@` authority portion from a raw URL string before reporting it.
fn redact_raw_url(raw: &str) -> String {
    if let Some((scheme, rest)) = raw.split_once("://") {
        let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let authority = &rest[..authority_end];
        if let Some((_, host_part)) = authority.rsplit_once('@') {
            return format!(
                "{scheme}://[REDACTED]@{host_part}{}",
                &rest[authority_end..]
            );
        }
    }
    raw.to_string()
}

/// Whether `name` is a ClickHouse name the scripts take: letters, digits, `_`.
pub fn is_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Whether `name` is a ClickHouse internal materialized-view backing table (`.inner...` with
/// only safe ASCII chars and no `..`).
fn is_internal_table_name(name: &str) -> bool {
    name.starts_with(".inner")
        && !name.contains("..")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Whether `name` may be safely interpolated into a backtick-quoted `DROP TABLE` statement
/// during post-restore cleanup: either a regular identifier (`is_name`) or a ClickHouse internal
/// materialized-view backing table.
fn is_droppable_table_name(name: &str) -> bool {
    is_name(name) || is_internal_table_name(name)
}

/// The user, password and address in `url` (`http://user:password@host:8123`).
fn parts_of(url: &str) -> Option<(String, Option<String>, Option<String>)> {
    let mut parsed = reqwest::Url::parse(url).ok()?;
    let decode = |text: &str| -> String {
        let bytes = text.as_bytes();
        let mut out = Vec::new();
        let mut index = 0;
        while index < bytes.len() {
            let hex = (bytes[index] == b'%')
                .then(|| text.get(index + 1..index + 3))
                .flatten()
                .and_then(|hex| u8::from_str_radix(hex, 16).ok());
            match hex {
                Some(byte) => {
                    out.push(byte);
                    index += 3;
                }
                None => {
                    out.push(bytes[index]);
                    index += 1;
                }
            }
        }
        String::from_utf8_lossy(&out).into_owned()
    };
    let user = Some(parsed.username())
        .filter(|name| !name.is_empty())
        .map(decode);
    let password = parsed.password().map(decode);
    let _ = parsed.set_username("");
    let _ = parsed.set_password(None);
    Some((
        parsed.as_str().trim_end_matches('/').to_string(),
        user,
        password,
    ))
}

impl ClickHouse {
    /// ClickHouse with config.env's user and password: at `url` when given,
    /// else in the install's Compose project.
    pub fn of(env: &Environment, folder: &Path, url: Option<&str>) -> Result<Self, String> {
        let user = env.or("CLICKHOUSE_USER", "default");
        let password = env
            .get("CLICKHOUSE_PASSWORD")
            .unwrap_or_default()
            .to_string();
        match url {
            Some(url) => {
                let (url, given_user, given_password) = parts_of(url).ok_or_else(|| {
                    format!("--clickhouse-url {} is not a URL.", redact_raw_url(url))
                })?;
                Ok(Self::Http {
                    url,
                    user: given_user.unwrap_or(user),
                    password: given_password.unwrap_or(password),
                })
            }
            None => Ok(Self::Compose {
                folder: folder.to_path_buf(),
                env: env.exported(),
                user,
                password,
            }),
        }
    }
}

/// `backup_clickhouse_client`: clickhouse-client in the install's clickhouse container.
fn client(
    folder: &Path,
    env: &[(String, String)],
    user: &str,
    password: &str,
    args: Vec<String>,
) -> Command {
    let mut all: Vec<String> = [
        "compose",
        "exec",
        "-T",
        "-e",
        "CLICKHOUSE_PASSWORD",
        "clickhouse",
        "clickhouse-client",
        "--host=127.0.0.1",
    ]
    .iter()
    .map(|word| word.to_string())
    .collect();
    all.push(format!("--user={user}"));
    all.extend(args);
    Command::new("docker", all)
        .envs(env)
        .env("CLICKHOUSE_PASSWORD", password)
        .cwd(folder.to_path_buf())
}

/// What went wrong with a request, as text.
fn said_http(error: reqwest::Error) -> String {
    error.to_string()
}

/// What went wrong with a file, as text.
fn said_io(error: std::io::Error) -> String {
    error.to_string()
}

/// A request of ClickHouse's HTTP interface: its answer, or written to `into`.
async fn http(
    url: &str,
    user: &str,
    password: &str,
    sql: Option<&str>,
    body: Vec<u8>,
    into: Option<&Path>,
) -> Result<String, String> {
    let mut query: Vec<(&str, &str)> = Vec::new();
    if let Some(sql) = sql {
        query.extend(INSERT_SETTINGS);
        query.push(("query", sql));
    }
    // One of OneUptime's own services: never asked through the outbound proxy or redirected.
    let builder = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
        .no_proxy()
        .redirect(Policy::none());
    let client = ou_http_kit::connecting_within(builder, Duration::from_secs(10))
        .build()
        .map_err(said_http)?;
    let request = client
        .post(format!("{url}/"))
        .query(&query)
        .header("X-ClickHouse-User", user)
        .header("X-ClickHouse-Key", password);
    let mut response = request.body(body).send().await.map_err(said_http)?;
    let status = response.status();
    let mut file = match into.filter(|_| status.is_success()) {
        Some(path) => Some(create_private_file(path).map_err(said_io)?),
        None => None,
    };
    let mut text = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(said_http)? {
        match file.as_mut() {
            Some(file) => std::io::Write::write_all(file, &chunk).map_err(said_io)?,
            None => text.extend_from_slice(&chunk),
        }
    }
    let text = String::from_utf8_lossy(&text).into_owned();
    if status.is_success() {
        Ok(text)
    } else {
        Err(text.trim().to_string())
    }
}

/// What a command said when it failed.
fn ran(runner: &dyn Runner, command: &Command) -> Result<String, String> {
    let finished = runner.run(command);
    if finished.succeeded() {
        return Ok(finished.stdout);
    }
    let why = finished
        .error
        .map(|error| format!(" ({error})"))
        .unwrap_or_default();
    Err(format!("{}{why}", finished.stderr.trim()))
}

impl ClickHouse {
    /// The answer to `sql`, as text.
    pub async fn query(&self, runner: &dyn Runner, sql: &str) -> Result<String, String> {
        match self {
            Self::Compose {
                folder,
                env,
                user,
                password,
            } => ran(
                runner,
                &client(folder, env, user, password, vec![format!("--query={sql}")]),
            ),
            Self::Http {
                url,
                user,
                password,
            } => http(url, user, password, None, sql.as_bytes().to_vec(), None).await,
        }
    }

    /// One statement, read from standard input as the scripts pipe it.
    pub async fn statement(&self, runner: &dyn Runner, sql: &str) -> Result<(), String> {
        self.statement_output(runner, sql).await.map(drop)
    }

    /// One statement, read from standard input (never the command line, so any
    /// secret in it stays out of `ps`), returning what ClickHouse answered.
    pub async fn statement_output(&self, runner: &dyn Runner, sql: &str) -> Result<String, String> {
        match self {
            Self::Compose {
                folder,
                env,
                user,
                password,
            } => {
                let finished = runner.run(
                    &client(folder, env, user, password, Vec::new())
                        .stdin(Input::Bytes(format!("{sql}\n").into_bytes())),
                );
                if finished.succeeded() {
                    Ok(finished.stdout)
                } else {
                    let combined = match (finished.stdout.trim(), finished.stderr.trim()) {
                        ("", err) => err.to_string(),
                        (out, "") => out.to_string(),
                        (out, err) => format!("{out}\n{err}"),
                    };
                    let why = finished
                        .error
                        .map(|error| format!(" ({error})"))
                        .unwrap_or_default();
                    Err(format!("{combined}{why}"))
                }
            }
            Self::Http {
                url,
                user,
                password,
            } => http(url, user, password, None, sql.as_bytes().to_vec(), None).await,
        }
    }

    /// The answer to `sql`, written to `path`.
    pub async fn query_into(
        &self,
        runner: &dyn Runner,
        sql: &str,
        path: &Path,
    ) -> Result<(), String> {
        match self {
            Self::Compose {
                folder,
                env,
                user,
                password,
            } => ran(
                runner,
                &client(folder, env, user, password, vec![format!("--query={sql}")])
                    .stdout(Output::File(path.to_path_buf())),
            )
            .map(drop),
            Self::Http {
                url,
                user,
                password,
            } => http(
                url,
                user,
                password,
                None,
                sql.as_bytes().to_vec(),
                Some(path),
            )
            .await
            .map(drop),
        }
    }

    /// `sql`, an INSERT, given the rows in `path`.
    pub async fn insert(&self, runner: &dyn Runner, sql: &str, path: &Path) -> Result<(), String> {
        match self {
            Self::Compose {
                folder,
                env,
                user,
                password,
            } => {
                let mut args: Vec<String> = INSERT_SETTINGS
                    .iter()
                    .map(|(name, value)| format!("--{name}={value}"))
                    .collect();
                args.push(format!("--query={sql}"));
                ran(
                    runner,
                    &client(folder, env, user, password, args)
                        .stdin(Input::File(path.to_path_buf())),
                )
                .map(drop)
            }
            Self::Http {
                url,
                user,
                password,
            } => {
                let rows = fs::read(path).map_err(said_io)?;
                http(url, user, password, Some(sql), rows, None)
                    .await
                    .map(drop)
            }
        }
    }
}

/// `backup_clickhouse_storage_tables`: the tables of `database` that hold rows.
pub async fn storage_tables(
    ch: &ClickHouse,
    runner: &dyn Runner,
    database: &str,
) -> Result<Vec<String>, String> {
    if !is_name(database) {
        return Err(format!(
            "Refusing unsafe ClickHouse database name: {database:?}"
        ));
    }
    let listing = ch
        .query(runner, &format!("SELECT name, engine FROM system.tables WHERE database = '{database}' AND NOT is_temporary ORDER BY name FORMAT TSV"))
        .await?;
    let mut tables = Vec::new();
    for line in listing.lines() {
        let Some((name, engine)) = line.split_once('\t') else {
            continue;
        };
        if name.is_empty()
            || is_internal_table_name(name)
            || !engine.ends_with("MergeTree")
            || EXCLUDED_TABLES.contains(&name)
        {
            continue;
        }
        if !is_name(name) {
            return Err(format!("Refusing unsafe ClickHouse table name: {name:?}"));
        }
        tables.push(name.to_string());
    }
    Ok(tables)
}

/// `backup_clickhouse_export`: `database`'s tables into `folder/name`.
pub async fn export(
    ch: &ClickHouse,
    runner: &dyn Runner,
    database: &str,
    folder: &Path,
    name: &str,
    reserve: u64,
    console: &mut Console<'_>,
) -> bool {
    if !is_name(database) {
        console.say(&format!(
            "ClickHouse backup failed: refusing unsafe database name {database:?}."
        ));
        return false;
    }
    let partial = folder.join(format!("{name}.partial"));
    let finished = folder.join(name);
    console.say(&format!(
        "Starting ClickHouse backup for database {database} into {}....",
        finished.display()
    ));
    let tables = match storage_tables(ch, runner, database).await {
        Ok(tables) => tables,
        Err(error) => {
            console.warn(&error);
            console.say(&format!("ClickHouse backup failed: could not list tables in database {database}. Check that ClickHouse is running (docker compose ps clickhouse), and CLICKHOUSE_USER and CLICKHOUSE_PASSWORD in config.env."));
            return false;
        }
    };
    if tables.is_empty() {
        console.say(&format!("ClickHouse backup failed: database {database} has no table that holds rows. Check CLICKHOUSE_DATABASE in config.env."));
        return false;
    }
    if let Some(bad) = tables.iter().find(|table| !is_name(table)) {
        console.say(&format!(
            "ClickHouse backup failed: refusing unsafe table name {bad:?}."
        ));
        return false;
    }
    let list = tables
        .iter()
        .map(|table| format!("'{table}'"))
        .collect::<Vec<_>>()
        .join(", ");
    let bytes: Option<u64> = ch
        .query(runner, &format!("SELECT sum(data_uncompressed_bytes) FROM system.parts WHERE active AND database = '{database}' AND table IN ({list})"))
        .await
        .ok()
        .and_then(|said| said.chars().filter(char::is_ascii_digit).collect::<String>().parse().ok());
    if let (Some(bytes), Some((_, free))) = (bytes, disk_space(runner, folder)) {
        let needed = bytes + bytes / 5;
        if free < needed + reserve {
            let besides = if reserve > 0 {
                format!(
                    ", and a scheduled backup leaves {} free on the disk besides",
                    human_size(reserve)
                )
            } else {
                String::new()
            };
            console.say(&format!("ClickHouse backup refused: {} has {} free, and ClickHouse's tables come to {} uncompressed, which the export writes as they are, so it needs about {}{besides}. Free some space there, or back ClickHouse up with its native backup (--clickhouse-native-backup), which ClickHouse compresses.", folder.display(), human_size(free), human_size(bytes), human_size(needed)));
            return false;
        }
    }
    let _ = fs::remove_dir_all(&partial);
    if create_private_dir_all(&partial).is_err() {
        console.say(&format!(
            "ClickHouse backup failed: could not create {}. Check that you may write to {}.",
            partial.display(),
            folder.display()
        ));
        return false;
    }
    for table in &tables {
        let shown = ch
            .query_into(
                runner,
                &format!("SHOW CREATE TABLE `{database}`.`{table}` FORMAT TabSeparatedRaw"),
                &partial.join(format!("{table}.ddl")),
            )
            .await;
        let rows = match shown {
            Ok(()) => {
                ch.query_into(
                    runner,
                    &format!("SELECT * FROM `{database}`.`{table}` FORMAT Native"),
                    &partial.join(format!("{table}.native")),
                )
                .await
            }
            Err(error) => Err(error),
        };
        if let Err(error) = rows {
            let _ = fs::remove_dir_all(&partial);
            console.warn(&error);
            console.say(&format!("ClickHouse backup failed: ClickHouse did not export {table}, and the export was deleted. Its error is above."));
            return false;
        }
    }
    let _ = fs::remove_dir_all(&finished);
    if fs::rename(&partial, &finished).is_err() {
        let _ = fs::remove_dir_all(&partial);
        console.say(&format!("ClickHouse backup failed: the export was written, but {} could not be renamed to {}. Check that you may write to {}.", partial.display(), finished.display(), folder.display()));
        return false;
    }
    console.say(&format!("ClickHouse backup completed successfully: {} ({} tables, each once; OneUptime makes its Distributed tables and views itself, and Security Events' vaults are never saved).", finished.display(), tables.len()));
    true
}

/// `backup_clickhouse_export_holds_tables`: whether a folder holds an export.
pub fn export_holds_tables(folder: &Path) -> bool {
    crate::dumps::names_in(folder)
        .iter()
        .any(|name| name.ends_with(".ddl") && folder.join(name).is_file())
}

/// A DDL's first line made to create `database`.`table` with `uuid`.
pub fn ddl_for(ddl: &str, database: &str, table: &str, uuid: &str) -> String {
    let (first, rest) = ddl
        .split_once('\n')
        .map_or((ddl, None), |(first, rest)| (first, Some(rest)));
    let after = first.strip_prefix("CREATE TABLE ").unwrap_or(first);
    let name_end = after
        .find(|c: char| c.is_whitespace() || c == '(')
        .unwrap_or(after.len());
    let line = format!(
        "CREATE TABLE `{database}`.`{table}` UUID '{uuid}'{}",
        &after[name_end..]
    );
    match rest {
        Some(rest) => format!("{line}\n{rest}"),
        None => line,
    }
}

/// Whether a DDL makes a table of the MergeTree family (`ENGINE = ...MergeTree`).
fn is_merge_tree(ddl: &str) -> bool {
    ddl.match_indices("ENGINE = ").any(|(at, found)| {
        let rest = &ddl[at + found.len()..];
        let letters: String = rest.chars().take_while(char::is_ascii_alphabetic).collect();
        letters.contains("MergeTree")
    })
}

/// `backup_clickhouse_restore_export`: the export in `folder` into a new `database`.
pub async fn restore_export(
    ch: &ClickHouse,
    runner: &dyn Runner,
    folder: &Path,
    database: &str,
    console: &mut Console<'_>,
) -> bool {
    if let Err(error) = ch
        .query(runner, &format!("CREATE DATABASE `{database}`"))
        .await
    {
        console.warn(&error);
        return false;
    }
    let mut count = 0;
    for name in crate::dumps::names_in(folder)
        .into_iter()
        .filter(|name| name.ends_with(".ddl"))
    {
        let table = name.trim_end_matches(".ddl").to_string();
        let ddl = fs::read_to_string(folder.join(&name)).unwrap_or_default();
        if EXCLUDED_TABLES.contains(&table.as_str()) {
            console.say(&format!("Left out {table}: Security Events' vaults are never restored. OneUptime makes it again, empty."));
            continue;
        }
        if !ddl
            .lines()
            .next()
            .unwrap_or_default()
            .starts_with("CREATE TABLE ")
            || !is_merge_tree(&ddl)
        {
            continue;
        }
        if !is_name(&table) {
            console.say(&format!("Left out {table}: restore.sh restores tables named with letters, digits and _ only."));
            continue;
        }
        let uuid = ch
            .query(runner, "SELECT generateUUIDv4()")
            .await
            .map(|said| said.trim().to_string())
            .unwrap_or_default();
        if uuid.len() != 36
            || !uuid
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase() || c == '-')
        {
            console.say(&format!("ClickHouse gave no UUID for {table}."));
            return false;
        }
        if let Err(error) = ch
            .statement(runner, &ddl_for(&ddl, database, &table, &uuid))
            .await
        {
            console.warn(&error);
            console.say(&format!("ClickHouse did not create {table}."));
            return false;
        }
        let rows = folder.join(format!("{table}.native"));
        if fs::metadata(&rows).is_ok_and(|meta| meta.len() > 0) {
            if let Err(error) = ch
                .insert(
                    runner,
                    &format!("INSERT INTO `{database}`.`{table}` FORMAT Native"),
                    &rows,
                )
                .await
            {
                console.warn(&error);
                console.say(&format!("ClickHouse did not take the rows of {table}."));
                return false;
            }
        }
        count += 1;
    }
    if count == 0 {
        console.say(&format!("{} holds no table to restore.", folder.display()));
        return false;
    }
    console.say(&format!("Restored {count} tables into {database}."));
    true
}

/// `backup_clickhouse_drop_views`: `database`'s materialized views dropped,
/// their statements kept in `file` first when given.
pub async fn drop_views(
    ch: &ClickHouse,
    runner: &dyn Runner,
    database: &str,
    file: Option<&Path>,
) -> Result<(), String> {
    if !is_name(database) {
        return Err(format!(
            "Refusing unsafe ClickHouse database name: {database:?}"
        ));
    }
    let views = ch.query(runner, &format!("SELECT name FROM system.tables WHERE database = '{database}' AND engine = 'MaterializedView' ORDER BY name FORMAT TSV")).await?;
    if let Some(file) = file {
        ch.query_into(runner, &format!("SELECT create_table_query || ';' FROM system.tables WHERE database = '{database}' AND engine = 'MaterializedView' ORDER BY name FORMAT TSVRaw"), file).await?;
    }
    for view in views.lines().map(str::trim).filter(|name| !name.is_empty()) {
        if !is_name(view) {
            return Err(format!("Refusing unsafe ClickHouse view name: {view:?}"));
        }
        ch.query(
            runner,
            &format!("DROP TABLE IF EXISTS `{database}`.`{view}` SYNC"),
        )
        .await?;
    }
    Ok(())
}

/// `backup_clickhouse_make_views`: the views kept in `file` made again.
pub async fn make_views(ch: &ClickHouse, runner: &dyn Runner, file: &Path) -> Result<(), String> {
    let kept = fs::read_to_string(file).unwrap_or_default();
    for statement in kept.lines().filter(|line| !line.trim().is_empty()) {
        let statement = statement.replacen(
            "CREATE MATERIALIZED VIEW ",
            "CREATE MATERIALIZED VIEW IF NOT EXISTS ",
            1,
        );
        ch.statement(runner, &statement).await?;
    }
    Ok(())
}

/// `backup_clickhouse_databases_there`: how many of `names` exist.
pub async fn databases_there(ch: &ClickHouse, runner: &dyn Runner, names: &[&str]) -> Option<u64> {
    let list = names
        .iter()
        .map(|name| format!("'{name}'"))
        .collect::<Vec<_>>()
        .join(", ");
    let said = ch
        .query(
            runner,
            &format!("SELECT count() FROM system.databases WHERE name IN ({list})"),
        )
        .await
        .ok()?;
    said.chars()
        .filter(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .ok()
}

/// How a switch ended: done, undone (1), or stuck halfway (2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Switched {
    /// `incoming` is `live` now.
    Done,
    /// Nothing changed.
    Undone,
    /// Neither done nor undone.
    Stuck,
}

/// `backup_clickhouse_switch`: `incoming` made `live`, the old one kept as `aside`.
pub async fn switch(
    ch: &ClickHouse,
    runner: &dyn Runner,
    live: &str,
    incoming: &str,
    aside: &str,
    views: &Path,
) -> Switched {
    let Some(had_live) = databases_there(ch, runner, &[live]).await else {
        return Switched::Undone;
    };
    if fs::write(views, "").is_err() {
        return Switched::Undone;
    }
    if had_live != 0 {
        let moved = match drop_views(ch, runner, live, Some(views)).await {
            Ok(()) => ch
                .query(runner, &format!("RENAME DATABASE `{live}` TO `{aside}`"))
                .await
                .map(drop),
            Err(error) => Err(error),
        };
        if moved.is_err() {
            return if make_views(ch, runner, views).await.is_ok() {
                Switched::Undone
            } else {
                Switched::Stuck
            };
        }
    }
    if ch
        .query(runner, &format!("RENAME DATABASE `{incoming}` TO `{live}`"))
        .await
        .is_err()
    {
        if had_live != 0 {
            let back = match ch
                .query(runner, &format!("RENAME DATABASE `{aside}` TO `{live}`"))
                .await
            {
                Ok(_) => make_views(ch, runner, views).await,
                Err(error) => Err(error),
            };
            if back.is_err() {
                return Switched::Stuck;
            }
        }
        return Switched::Undone;
    }
    Switched::Done
}

/// `backup_clickhouse_switch_back`: `live` back to `restored`, and `aside` back to `live`.
pub async fn switch_back(
    ch: &ClickHouse,
    runner: &dyn Runner,
    live: &str,
    restored: &str,
    aside: &str,
    views: &Path,
) -> bool {
    if drop_views(ch, runner, live, None).await.is_err()
        || ch
            .query(runner, &format!("RENAME DATABASE `{live}` TO `{restored}`"))
            .await
            .is_err()
    {
        return false;
    }
    match databases_there(ch, runner, &[aside]).await {
        Some(1) => {
            ch.query(runner, &format!("RENAME DATABASE `{aside}` TO `{live}`"))
                .await
                .is_ok()
                && make_views(ch, runner, views).await.is_ok()
        }
        Some(0) => true,
        _ => false,
    }
}

/// `backup_clickhouse_drop_database`.
pub async fn drop_database(
    ch: &ClickHouse,
    runner: &dyn Runner,
    database: &str,
) -> Result<(), String> {
    ch.query(
        runner,
        &format!("DROP DATABASE IF EXISTS `{database}` SYNC"),
    )
    .await
    .map(drop)
}

/// `backup_clickhouse_except_clause`: leaves Security Events' vaults out of
/// native `BACKUP DATABASE` and `RESTORE DATABASE`.
pub fn except_clause() -> String {
    let tables = EXCLUDED_TABLES
        .iter()
        .map(|table| format!("`{table}`"))
        .collect::<Vec<_>>()
        .join(", ");
    format!("EXCEPT TABLES {tables}")
}

/// `backup_clickhouse_is_destination`: whether `destination` is a single
/// `BACKUP DATABASE` / `RESTORE DATABASE` destination (`S3(...)`, `Disk(...)`,
/// `File(...)`, `AzureBlobStorage(...)`, or `Null`) parsed as a single balanced
/// function call with properly tokenized ClickHouse string literals and no
/// trailing tokens, SQL comments, or statement separators.
pub fn is_native_destination(destination: &str) -> bool {
    let trimmed = destination.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed == "Null" {
        return true;
    }
    let Some(body) = ["S3(", "Disk(", "File(", "AzureBlobStorage("]
        .iter()
        .find_map(|prefix| trimmed.strip_prefix(prefix))
    else {
        return false;
    };
    let bytes = body.as_bytes();
    let mut depth: usize = 1;
    let mut in_quote = false;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if in_quote {
            if b == b'\\' {
                if i + 1 >= bytes.len() {
                    return false;
                }
                i += 2;
                continue;
            }
            if b == b'\'' {
                if bytes.get(i + 1) == Some(&b'\'') {
                    i += 2;
                    continue;
                }
                in_quote = false;
            }
            i += 1;
            continue;
        }
        match b {
            b';' | b'\n' | b'\r' | b'`' => return false,
            b'-' if bytes.get(i + 1) == Some(&b'-') => return false,
            b'/' if bytes.get(i + 1) == Some(&b'*') => return false,
            b'\'' => in_quote = true,
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return i + 1 == bytes.len();
                }
            }
            _ => {}
        }
        i += 1;
    }
    false
}

/// `backup_clickhouse_resolve`: fills `{BACKUP}`, `{DAY}`, and `{TIMESTAMP}`.
pub fn resolve_native_destination(
    template: &str,
    backup: &str,
    day: &str,
    timestamp: &str,
) -> String {
    template
        .replace("{BACKUP}", backup)
        .replace("{DAY}", day)
        .replace("{TIMESTAMP}", timestamp)
}

/// The engine name of a native destination (`File`, `Disk`, `S3`, `AzureBlobStorage`, `Null`).
pub fn native_destination_engine(destination: &str) -> &str {
    destination.split('(').next().unwrap_or(destination).trim()
}

/// `backup_clickhouse_shown`: whole for `File(...)`, `Disk(...)`, and `Null`;
/// `<Engine>(...)` for destinations that may carry credentials.
pub fn shown_native_destination(destination: &str) -> String {
    if destination.starts_with("File(") || destination.starts_with("Disk(") || destination == "Null"
    {
        destination.to_string()
    } else {
        format!("{}(...)", native_destination_engine(destination))
    }
}

fn push_unique_secret(secrets: &mut Vec<String>, candidate: String) {
    if !candidate.is_empty() && !secrets.contains(&candidate) {
        secrets.push(candidate);
    }
}

/// Extracts single-quoted ClickHouse string literals (handling `\'`, `\\`, and `''` escapes)
/// as `(raw_inside_quotes, unescaped)` pairs.
fn parse_clickhouse_quoted_args(body: &str) -> Vec<(String, String)> {
    let bytes = body.as_bytes();
    let mut args = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'\'' {
            i += 1;
            continue;
        }
        let start = i + 1;
        i += 1;
        let mut unescaped = String::new();
        while i < bytes.len() {
            let b = bytes[i];
            if b == b'\\' && i + 1 < bytes.len() {
                if let Some(ch) = body[i + 1..].chars().next() {
                    unescaped.push(ch);
                    i += 1 + ch.len_utf8();
                    continue;
                }
            }
            if b == b'\'' {
                if bytes.get(i + 1) == Some(&b'\'') {
                    unescaped.push('\'');
                    i += 2;
                    continue;
                }
                let raw = body[start..i].to_string();
                args.push((raw, unescaped));
                i += 1;
                break;
            }
            if let Some(ch) = body[i..].chars().next() {
                unescaped.push(ch);
                i += ch.len_utf8();
            } else {
                break;
            }
        }
    }
    args
}

/// `backup_clickhouse_secrets_of`: single-quoted arguments of `S3(...)` or
/// `AzureBlobStorage(...)` after the first, plus the first when it holds `=`
/// or URL userinfo credentials (`scheme://user:pass@host`), handling ClickHouse
/// `\'` and `''` string escapes.
pub fn secrets_of_destination(destination: &str) -> Vec<String> {
    if !destination.starts_with("S3(") && !destination.starts_with("AzureBlobStorage(") {
        return Vec::new();
    }
    let Some((_, body)) = destination.split_once('(') else {
        return Vec::new();
    };
    let mut secrets = Vec::new();
    for (idx, (raw, unescaped)) in parse_clickhouse_quoted_args(body).into_iter().enumerate() {
        if idx == 0 {
            if raw.contains('=') || unescaped.contains('=') {
                push_unique_secret(&mut secrets, raw.clone());
                push_unique_secret(&mut secrets, unescaped.clone());
            }
            for candidate in [&raw, &unescaped] {
                if let Ok(parsed) = reqwest::Url::parse(candidate) {
                    if let Some(password) = parsed.password() {
                        push_unique_secret(&mut secrets, password.to_string());
                        if let Some((_, _, Some(decoded))) = parts_of(candidate) {
                            push_unique_secret(&mut secrets, decoded);
                        }
                    }
                }
            }
        } else {
            push_unique_secret(&mut secrets, raw);
            push_unique_secret(&mut secrets, unescaped);
        }
    }
    secrets
}

/// `backup_clickhouse_masked`: removes `(query: ...)` lines and replaces every
/// secret extracted from `destination` with `[HIDDEN]`.
pub fn mask_destination_output(output: &str, destination: &str) -> String {
    let secrets = secrets_of_destination(destination);
    let mut masked_lines = Vec::new();
    for line in output.lines() {
        if line.starts_with("(query: ") {
            continue;
        }
        let mut owned = line.to_string();
        for secret in &secrets {
            if !secret.is_empty() {
                owned = owned.replace(secret, "[HIDDEN]");
            }
        }
        masked_lines.push(owned);
    }
    masked_lines.join("\n")
}

/// `backup_clickhouse_async_id`: extracts the leading UUID from ClickHouse's
/// `ASYNC` response (`"<uuid>\tCREATING_BACKUP"`).
pub fn parse_async_id(answer: &str) -> Option<String> {
    for line in answer.lines() {
        let trimmed = line.trim_start();
        let token = trimmed.split_whitespace().next().unwrap_or_default();
        if is_lowercase_uuid(token) && trimmed.len() > token.len() {
            return Some(token.to_string());
        }
    }
    None
}

fn is_lowercase_uuid(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (idx, &byte) in bytes.iter().enumerate() {
        let is_dash = matches!(idx, 8 | 13 | 18 | 23);
        if is_dash {
            if byte != b'-' {
                return false;
            }
        } else if !matches!(byte, b'0'..=b'9' | b'a'..=b'f') {
            return false;
        }
    }
    true
}

/// `backup_clickhouse_native_hint`: actionable advice for common ClickHouse
/// native backup errors.
pub fn native_hint(error: &str) -> Option<&'static str> {
    if error.contains("BACKUP_ALREADY_EXISTS") {
        return Some(
            "ClickHouse writes over no backup: put {BACKUP}, the dump's name, in CLICKHOUSE_BACKUP_DESTINATION, which gives each backup a place of its own, such as File('clickhouse-{BACKUP}/'). {DAY} comes round again a month later.",
        );
    }
    if error.contains("allowed_disk") {
        return Some(
            "Docker Compose's ClickHouse declares no disk for Disk(...) to name: set CLICKHOUSE_BACKUP_DESTINATION to File('clickhouse-{BACKUP}/'), which it writes in its own volume, or to S3(...).",
        );
    }
    None
}

/// `backup_clickhouse_file_folder`: container path of a relative `File('...')`
/// backup under `/var/lib/clickhouse/backups/`.
pub fn file_backup_folder(destination: &str) -> Option<String> {
    let inner = destination.strip_prefix("File('")?.strip_suffix("')")?;
    let trimmed = inner.trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let first = trimmed.bytes().next()?;
    if !(first.is_ascii_alphanumeric() || first == b'_') {
        return None;
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'-'))
    {
        return None;
    }
    let wrapped = format!("/{trimmed}/");
    if wrapped.contains("/../") || wrapped.contains("/./") || wrapped.contains("//") {
        return None;
    }
    Some(format!("/var/lib/clickhouse/backups/{trimmed}"))
}

/// `backup_clickhouse_record_value`: reads `key=value` from `native-backup.txt`.
pub fn record_value(record_path: &Path, key: &str) -> Option<String> {
    let contents = fs::read_to_string(record_path).ok()?;
    let prefix = format!("{key}=");
    contents
        .lines()
        .find_map(|line| line.strip_prefix(&prefix).map(str::to_string))
}

/// `program`, run in the install's clickhouse container.
fn run_in_container(install: &Install, runner: &dyn Runner, program: &[&str]) -> Finished {
    let mut args = words(&["exec", "-T", "clickhouse"]);
    args.extend(words(program));
    runner.run(&compose(&install.folder, &install.env, &args))
}

/// `backup_clickhouse_forget`: deletes the native backup that the record in `ch_folder`, the
/// ClickHouse folder of a deleted dump, says ClickHouse wrote in its own volume. One kept
/// elsewhere, in S3 or on a disk, is left to where it is kept. ClickHouse asked at a URL
/// (`is_at_url`) runs no `rm`, so then it says what is left, and where.
pub fn forget_native_backup(
    install: &Install,
    runner: &dyn Runner,
    is_at_url: bool,
    ch_folder: &Path,
    console: &mut Console<'_>,
) {
    let Some(destination) = record_value(&ch_folder.join("native-backup.txt"), "destination")
    else {
        return;
    };
    let Some(path) = file_backup_folder(&destination) else {
        return;
    };
    if is_at_url {
        console.say(&format!("Its native ClickHouse backup, {destination}, was not deleted: ClickHouse is asked at a URL (--clickhouse-url), and only the server it runs on can delete it. Delete {path} there."));
        return;
    }
    let deleted = run_in_container(install, runner, &["rm", "-rf", "--", &path]);
    console.relay(&deleted.stderr);
    if deleted.succeeded() {
        console.say(&format!(
            "Deleted its native ClickHouse backup, {destination}."
        ));
    } else {
        console.say(&format!("Could not delete its native ClickHouse backup, {destination}: delete it with docker compose exec clickhouse rm -rf {path}"));
    }
}

/// Says that there is no native backup at `destination`, when that is a place in ClickHouse's own
/// volume and holds none. A backup is a folder with `.backup` in it, or an archive
/// (`File('clickhouse.zip')`).
pub fn missing_native_backup(
    install: &Install,
    runner: &dyn Runner,
    destination: &str,
) -> Option<String> {
    let path = file_backup_folder(destination)?;
    let inside = format!("{path}/.backup");
    let looked = run_in_container(install, runner, &["test", "-f", &inside, "-o", "-f", &path]);
    (!looked.succeeded()).then(|| format!("There is no native ClickHouse backup at {destination}: ClickHouse's {path} holds none. See what is there with docker compose exec clickhouse ls /var/lib/clickhouse/backups"))
}

/// `backup_offsite_native_stays`: when a native backup stays on the server
/// (`File(...)` or `Disk(...)`), returns the explanation to print.
pub fn native_backup_stays_message(destination: &str) -> Option<String> {
    if destination.starts_with("File(") {
        Some(format!(
            "ClickHouse's native backup was not copied off this server: ClickHouse wrote it to {destination}, in its own volume, on this server, and npm run backup copies only what is in the backup folder. To have it off the server too, set CLICKHOUSE_BACKUP_DESTINATION to S3(...), or back ClickHouse up with --with-clickhouse, whose export is copied with each backup."
        ))
    } else if destination.starts_with("Disk(") {
        Some(format!(
            "ClickHouse's native backup was not copied off this server: ClickHouse wrote it to {destination}, a disk of its own, and npm run backup copies only what is in the backup folder. To have it off the server too, set CLICKHOUSE_BACKUP_DESTINATION to S3(...), or back ClickHouse up with --with-clickhouse, whose export is copied with each backup."
        ))
    } else {
        None
    }
}

/// `backup_clickhouse_file_room`: checks ClickHouse's `default` disk free space
/// before running a `File(...)` native backup.
pub async fn check_file_room(
    ch: &ClickHouse,
    runner: &dyn Runner,
    database: &str,
) -> Result<(), String> {
    let digits = |text: String| -> Option<u64> {
        let filtered: String = text.chars().filter(char::is_ascii_digit).collect();
        filtered.parse().ok()
    };
    let bytes = ch
        .query(
            runner,
            &format!(
                "SELECT sum(bytes_on_disk) FROM system.parts WHERE active AND database = '{database}'"
            ),
        )
        .await
        .ok()
        .and_then(digits);
    let free = ch
        .query(
            runner,
            "SELECT free_space FROM system.disks WHERE name = 'default'",
        )
        .await
        .ok()
        .and_then(digits);
    let (Some(bytes), Some(free)) = (bytes, free) else {
        return Ok(());
    };
    let needed = bytes.saturating_add(bytes / 5);
    if free < needed {
        return Err(format!(
            "ClickHouse native backup refused: ClickHouse's disk has {} free, and its database {database} takes {}, which a File(...) backup copies onto the same disk, so it needs about {}. Free some space there, or back ClickHouse up to S3(...).",
            human_size(free),
            human_size(bytes),
            human_size(needed),
        ));
    }
    Ok(())
}

/// `backup_clickhouse_wait`: polls `system.backups` for `id` until
/// `BACKUP_CREATED` or `RESTORED`, masking secrets on failure.
pub async fn wait_for_backup(
    ch: &ClickHouse,
    runner: &dyn Runner,
    id: &str,
    destination: &str,
    pause: &dyn Fn(Duration),
) -> Result<(), String> {
    const MAX_POLLS: usize = 43_200; // 24 hours at 2s intervals
    for _ in 0..MAX_POLLS {
        let sql =
            format!("SELECT status, error FROM system.backups WHERE id = '{id}' FORMAT TSVRaw");
        let answer = match ch.query(runner, &sql).await {
            Ok(answer) => answer,
            Err(error) => {
                let masked = mask_destination_output(&error, destination);
                let mut msg = String::new();
                if !masked.trim().is_empty() {
                    msg.push_str(masked.trim());
                    msg.push('\n');
                }
                msg.push_str(&format!(
                    "ClickHouse stopped answering while it ran. See how it went with: docker compose exec clickhouse clickhouse-client --query \"SELECT status, error FROM system.backups WHERE id = '{id}'\""
                ));
                return Err(msg);
            }
        };
        let trimmed = answer.trim_end_matches(['\r', '\n']);
        let (status, raw_error) = match trimmed.split_once('\t') {
            Some((status, error)) => (status.trim(), error),
            None => (trimmed.trim(), ""),
        };
        match status {
            "BACKUP_CREATED" | "RESTORED" => return Ok(()),
            "CREATING_BACKUP" | "RESTORING" => pause(Duration::from_secs(2)),
            "" => {
                return Err(
                    "ClickHouse no longer knows of it: was it restarted while it ran?".to_string(),
                );
            }
            other => {
                let reason = raw_error
                    .split(", Stack trace")
                    .next()
                    .unwrap_or(raw_error)
                    .trim();
                let reason = if reason.is_empty() {
                    "ClickHouse gave no reason."
                } else {
                    reason
                };
                return Err(mask_destination_output(
                    &format!("{reason} ({other})"),
                    destination,
                ));
            }
        }
    }
    Err("ClickHouse native backup timed out waiting for completion.".to_string())
}

/// `backup_clickhouse_native_backup`: runs `BACKUP DATABASE ... ASYNC`, polls
/// `system.backups`, and writes `<ch_folder>/native-backup.txt` without keys.
/// Returns `Some(resolved_destination)` on success.
#[allow(clippy::too_many_arguments)]
pub async fn native_backup(
    ch: &ClickHouse,
    runner: &dyn Runner,
    pause: &dyn Fn(Duration),
    database: &str,
    ch_folder: &Path,
    backup_stem: &str,
    template: &str,
    day: &str,
    now: DateTime<Utc>,
    console: &mut Console<'_>,
) -> Option<String> {
    if !is_native_destination(template) {
        console.warn(&format!(
            "ClickHouse native backup failed: destination is not one BACKUP DATABASE takes (S3(...), Disk(...), File(...), AzureBlobStorage(...), or Null): {}.",
            shown_native_destination(template)
        ));
        return None;
    }
    let timestamp = now.format("%Y%m%dT%H%M%SZ").to_string();
    let destination = resolve_native_destination(template, backup_stem, day, &timestamp);
    let engine = native_destination_engine(&destination);
    let shown = shown_native_destination(&destination);
    console.say(&format!(
        "Starting native ClickHouse backup for database {database} to {shown}...."
    ));
    if engine == "File" {
        if let Err(error) = check_file_room(ch, runner, database).await {
            console.warn(&error);
            return None;
        }
    }
    let sql = format!(
        "BACKUP DATABASE `{database}` {} TO {destination} ASYNC",
        except_clause()
    );
    let id = match ch.statement_output(runner, &sql).await {
        Ok(answer) => {
            let masked = mask_destination_output(&answer, &destination);
            match parse_async_id(&masked) {
                Some(id) => id,
                None => {
                    if !masked.trim().is_empty() {
                        console.warn(masked.trim());
                    }
                    if let Some(hint) = native_hint(&masked) {
                        console.warn(hint);
                    }
                    console.warn(
                        "ClickHouse native backup failed: ClickHouse did not answer with the id of a backup it started.",
                    );
                    return None;
                }
            }
        }
        Err(error) => {
            let masked = mask_destination_output(&error, &destination);
            if !masked.trim().is_empty() {
                console.warn(masked.trim());
            }
            if let Some(hint) = native_hint(&masked) {
                console.warn(hint);
            }
            console.warn(
                "ClickHouse native backup failed: ClickHouse did not start it, and says why above.",
            );
            return None;
        }
    };
    if let Err(error) = wait_for_backup(ch, runner, &id, &destination, pause).await {
        console.warn(&error);
        if let Some(hint) = native_hint(&error) {
            console.warn(hint);
        }
        console.warn(
            "ClickHouse native backup failed: ClickHouse did not make it, and says why above.",
        );
        return None;
    }
    let mut record = String::from(
        "# The native ClickHouse backup made with this dump (#12902), without its keys.\n\
         # npm run restore -- --clickhouse-native-restore restores it: from the\n\
         # destination below, else from CLICKHOUSE_BACKUP_DESTINATION with its\n\
         # placeholders filled in with these values.\n",
    );
    record.push_str(&format!("database={database}\n"));
    record.push_str(&format!("engine={engine}\n"));
    record.push_str(&format!("backup={backup_stem}\n"));
    record.push_str(&format!("day={day}\n"));
    record.push_str(&format!("timestamp={timestamp}\n"));
    if matches!(engine, "File" | "Disk") {
        record.push_str(&format!("destination={destination}\n"));
    }
    if create_private_dir_all(ch_folder).is_err()
        || write_file_atomically(&ch_folder.join("native-backup.txt"), &record, PRIVATE_MODE)
            .is_err()
    {
        console.warn(&format!(
            "The native backup was made, but {}/native-backup.txt, which says where, could not be written: restore it with npm run restore -- --clickhouse-native-restore=\"<CLICKHOUSE_BACKUP_DESTINATION, as it was made>\".",
            ch_folder.display()
        ));
    }
    console.say(&format!(
        "ClickHouse native backup completed successfully ({engine})."
    ));
    Some(destination)
}

/// `backup_clickhouse_restore_destination`: resolves the destination for a
/// native ClickHouse restore from `--clickhouse-native-restore=<dest>`, else
/// `native-backup.txt`, else `CLICKHOUSE_BACKUP_DESTINATION`.
pub fn resolve_restore_destination(
    given: &str,
    template: &str,
    record: &Path,
    dump: &str,
) -> Result<String, String> {
    let mut backup = dump
        .strip_prefix("db-")
        .unwrap_or(dump)
        .strip_suffix(".backup")
        .unwrap_or(dump)
        .to_string();
    let mut day = day_of_month(dump).unwrap_or_default();
    let mut timestamp = String::new();
    if record.is_file() {
        if given.is_empty() {
            if let Some(recorded) = record_value(record, "destination") {
                if !recorded.is_empty() {
                    return Ok(recorded);
                }
            }
        }
        if let Some(recorded_backup) = record_value(record, "backup").filter(|v| !v.is_empty()) {
            backup = recorded_backup;
        }
        if let Some(recorded_day) = record_value(record, "day").filter(|v| !v.is_empty()) {
            day = recorded_day;
        }
        if let Some(recorded_ts) = record_value(record, "timestamp") {
            timestamp = recorded_ts;
        }
    }
    let chosen = if !given.is_empty() { given } else { template };
    if chosen.is_empty() {
        return Err(format!(
            "Nothing says where the native ClickHouse backup of {dump} is: set CLICKHOUSE_BACKUP_DESTINATION in config.env as it was when the backup was made, or name it: npm run restore -- {dump} --clickhouse-native-restore=\"File('clickhouse-...')\"."
        ));
    }
    if chosen.contains("{TIMESTAMP}") && timestamp.is_empty() {
        return Err(format!(
            "The destination holds {{TIMESTAMP}}, the time the native ClickHouse backup was made, which nothing beside {dump} records. Name the backup with that time in: npm run restore -- {dump} --clickhouse-native-restore=\"<destination>\"."
        ));
    }
    Ok(resolve_native_destination(
        chosen, &backup, &day, &timestamp,
    ))
}

/// `backup_clickhouse_keep_storage_only`: drops materialized views, non-MergeTree
/// tables, internal `.` tables, and `EXCLUDED_TABLES` after a native restore.
pub async fn keep_storage_only(
    ch: &ClickHouse,
    runner: &dyn Runner,
    database: &str,
) -> Result<(), String> {
    if !is_name(database) {
        return Err(format!(
            "Refusing unsafe ClickHouse database name: {database:?}"
        ));
    }
    drop_views(ch, runner, database, None).await?;
    let listing = ch
        .query(
            runner,
            &format!(
                "SELECT name, engine FROM system.tables WHERE database = '{database}' AND NOT is_temporary ORDER BY name FORMAT TSV"
            ),
        )
        .await?;
    for line in listing.lines() {
        let Some((name, engine)) = line.split_once('\t') else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let keep = engine.ends_with("MergeTree")
            && !name.starts_with('.')
            && !EXCLUDED_TABLES.contains(&name);
        if keep {
            continue;
        }
        if !is_droppable_table_name(name) {
            return Err(format!("Refusing unsafe ClickHouse table name: {name:?}"));
        }
        ch.query(
            runner,
            &format!("DROP TABLE IF EXISTS `{database}`.`{name}` SYNC"),
        )
        .await?;
    }
    Ok(())
}

/// `backup_clickhouse_native_restore`: runs `RESTORE DATABASE ... AS ... FROM ... ASYNC`,
/// waits on `system.backups`, and trims non-storage tables via `keep_storage_only`.
pub async fn native_restore(
    ch: &ClickHouse,
    runner: &dyn Runner,
    pause: &dyn Fn(Duration),
    destination: &str,
    source_database: &str,
    target_database: &str,
    console: &mut Console<'_>,
) -> bool {
    if !is_native_destination(destination) {
        console.say(&format!(
            "ClickHouse native restore destination is not valid: {}.",
            shown_native_destination(destination)
        ));
        return false;
    }
    let sql = format!(
        "RESTORE DATABASE `{source_database}` AS `{target_database}` {} FROM {destination} ASYNC",
        except_clause()
    );
    let id = match ch.statement_output(runner, &sql).await {
        Ok(answer) => {
            let masked = mask_destination_output(&answer, destination);
            match parse_async_id(&masked) {
                Some(id) => id,
                None => {
                    if !masked.trim().is_empty() {
                        console.say(masked.trim());
                    }
                    console.say("ClickHouse did not answer with the id of a restore it started.");
                    return false;
                }
            }
        }
        Err(error) => {
            let masked = mask_destination_output(&error, destination);
            if !masked.trim().is_empty() {
                console.say(masked.trim());
            }
            return false;
        }
    };
    if let Err(error) = wait_for_backup(ch, runner, &id, destination, pause).await {
        console.say(&error);
        return false;
    }
    if let Err(error) = keep_storage_only(ch, runner, target_database).await {
        console.say(&mask_destination_output(&error, destination));
        return false;
    }
    console.say(&format!(
        "Restored {} into {target_database}: each table that holds rows, once.",
        shown_native_destination(destination)
    ));
    true
}
