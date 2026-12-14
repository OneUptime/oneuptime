//! ClickHouse, as backup.sh and restore.sh export and restore it
//! (Scripts/Install/BackupClickhouse.sh): each table that holds rows, as
//! its `SHOW CREATE TABLE` (`<table>.ddl`) and its rows in ClickHouse's
//! Native format (`<table>.native`). Asked through `docker compose exec
//! clickhouse clickhouse-client`, as the scripts ask it, or at a URL of
//! ClickHouse's HTTP interface (`--clickhouse-url`).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::console::Console;
use crate::dumps::{disk_space, human_size};
use crate::runner::{Command, Input, Output, Runner};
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
    ("insert_deduplicate", "0"),
    ("max_partitions_per_insert_block", "0"),
    ("async_insert", "0"),
];

/// How ClickHouse is asked.
#[derive(Debug, Clone, PartialEq, Eq)]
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

/// Whether `name` is a ClickHouse name the scripts take: letters, digits, `_`.
pub fn is_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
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
                let (url, given_user, given_password) =
                    parts_of(url).ok_or_else(|| format!("--clickhouse-url {url} is not a URL."))?;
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
    let client = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
        .connect_timeout(Duration::from_secs(10))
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
        Some(path) => Some(fs::File::create(path).map_err(said_io)?),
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
        match self {
            Self::Compose {
                folder,
                env,
                user,
                password,
            } => ran(
                runner,
                &client(folder, env, user, password, Vec::new())
                    .stdin(Input::Bytes(sql.as_bytes().to_vec())),
            )
            .map(drop),
            Self::Http {
                url,
                user,
                password,
            } => http(url, user, password, None, sql.as_bytes().to_vec(), None)
                .await
                .map(drop),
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
    let listing = ch
        .query(runner, &format!("SELECT name, engine FROM system.tables WHERE database = '{database}' AND NOT is_temporary ORDER BY name FORMAT TSV"))
        .await?;
    Ok(listing
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .filter(|(name, engine)| {
            !name.is_empty()
                && !name.starts_with('.')
                && engine.ends_with("MergeTree")
                && !EXCLUDED_TABLES.contains(name)
        })
        .map(|(name, _)| name.to_string())
        .collect())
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
    if fs::create_dir_all(&partial).is_err() {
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
    let views = ch.query(runner, &format!("SELECT name FROM system.tables WHERE database = '{database}' AND engine = 'MaterializedView' ORDER BY name FORMAT TSV")).await?;
    if let Some(file) = file {
        ch.query_into(runner, &format!("SELECT create_table_query || ';' FROM system.tables WHERE database = '{database}' AND engine = 'MaterializedView' ORDER BY name FORMAT TSVRaw"), file).await?;
    }
    for view in views.split_whitespace() {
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
