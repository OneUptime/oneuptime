//! A ClickHouse of the test's own, as backups and restores see it: its databases with their
//! tables and how many rows each holds, the backups it wrote to the test's object storage, and
//! how each operation went (`system.backups`). It runs what OneUptime sends it - `BACKUP`,
//! `RESTORE`, `RENAME DATABASE`, `DROP`, `CREATE` - on those, and fails what it is told to.
//! Included by the test files that need it (`#[path]`), so not every file uses every helper.
#![allow(dead_code)]

use super::object_storage::ObjectStorage;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Router;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;

/// A database's tables: the rows each holds, `None` for a materialized view.
pub type Tables = BTreeMap<String, Option<u64>>;

#[derive(Debug, Default)]
struct Held {
    databases: BTreeMap<String, Tables>,
    /// What each place in the storage holds: the tables backed up there.
    backups: HashMap<String, Tables>,
    /// Each operation's answers, the last one kept.
    operations: HashMap<String, VecDeque<Vec<Value>>>,
    statements: Vec<String>,
    failures: Vec<(String, usize, String)>,
    /// The next operation's answers, in place of one that succeeds at once.
    scripted: VecDeque<VecDeque<Vec<Value>>>,
    free_space: Option<u64>,
    /// The database the next `RENAME` of it leaves behind again, with these tables.
    made_again: Option<(String, Tables)>,
}

/// The server. Its clones share its databases.
#[derive(Debug, Clone)]
pub struct FakeClickhouse {
    held: Arc<Mutex<Held>>,
    storage: ObjectStorage,
    /// Its address.
    pub url: String,
}

/// A table and its rows; a view has none.
pub type Table<'a> = (&'a str, Option<u64>);

/// A database and its tables.
pub type Database<'a> = (&'a str, &'a [Table<'a>]);

/// A row of `system.backups`.
pub fn status(status: &str, error: &str, files: u64, bytes: u64) -> Value {
    json!({ "status": status, "error": error, "num_files": files, "total_size": bytes,
            "files_read": files, "bytes_read": bytes })
}

impl FakeClickhouse {
    /// Starts it, holding `databases`; its backups go to `storage`.
    pub async fn start(
        storage: &ObjectStorage,
        databases: &[Database<'_>],
    ) -> std::io::Result<Self> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let held = Held {
            databases: databases
                .iter()
                .map(|(name, tables)| {
                    let tables = tables
                        .iter()
                        .map(|(table, rows)| (table.to_string(), *rows))
                        .collect();
                    (name.to_string(), tables)
                })
                .collect(),
            free_space: Some(1 << 40),
            ..Held::default()
        };
        let server = Self {
            held: Arc::new(Mutex::new(held)),
            storage: storage.clone(),
            url: format!("http://{}", listener.local_addr()?),
        };
        let app = Router::new().fallback(answer).with_state(server.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        Ok(server)
    }

    /// Its databases.
    pub fn databases(&self) -> Vec<String> {
        self.held.lock().databases.keys().cloned().collect()
    }

    /// A database's tables.
    pub fn tables(&self, database: &str) -> Tables {
        let held = self.held.lock();
        held.databases.get(database).cloned().unwrap_or_default()
    }

    /// Writes a table's rows.
    pub fn set_rows(&self, database: &str, table: &str, rows: u64) {
        let mut held = self.held.lock();
        let tables = held.databases.entry(database.to_string()).or_default();
        tables.insert(table.to_string(), Some(rows));
    }

    /// Every statement run since this was last called.
    pub fn take_statements(&self) -> Vec<String> {
        std::mem::take(&mut self.held.lock().statements)
    }

    /// Fails the next `times` statements that start with `statement`, with ClickHouse's `error`.
    pub fn fail(&self, statement: &str, times: usize, error: &str) {
        let failure = (statement.to_string(), times, error.to_string());
        self.held.lock().failures.push(failure);
    }

    /// The next operation answers each of `answers` in turn, then the last of them for ever:
    /// the rows `system.backups` has of it, one a replica.
    pub fn script(&self, answers: Vec<Vec<Value>>) {
        self.held.lock().scripted.push_back(answers.into());
    }

    /// The next `RENAME DATABASE` of `database` finds it made again right after, holding
    /// `tables`: what a worker that boots while a restore runs does.
    pub fn make_again_after_rename(&self, database: &str, tables: &[Table<'_>]) {
        let tables = tables
            .iter()
            .map(|(table, rows)| (table.to_string(), *rows))
            .collect();
        self.held.lock().made_again = Some((database.to_string(), tables));
    }

    /// The free space of its disk; no disk at all for `None`.
    pub fn set_free_space(&self, bytes: Option<u64>) {
        self.held.lock().free_space = bytes;
    }
}

/// The text between `open` and the next `close`.
fn between<'a>(text: &'a str, open: &str, close: char) -> Option<&'a str> {
    text.split_once(open)?.1.split(close).next()
}

/// Every name in backticks.
fn names(text: &str) -> Vec<String> {
    text.split('`')
        .skip(1)
        .step_by(2)
        .map(str::to_string)
        .collect()
}

impl Held {
    /// What the operation `sql` started says from now on.
    fn started(&mut self, sql: &str, succeeded: &str, files: u64, bytes: u64) -> bool {
        let id = between(sql, "id = '", '\'').unwrap_or_default().to_string();
        let scripted = self.scripted.pop_front();
        let is_scripted = scripted.is_some();
        let answers =
            scripted.unwrap_or_else(|| VecDeque::from([vec![status(succeeded, "", files, bytes)]]));
        self.operations.insert(id, answers);
        !is_scripted
    }

    fn backup(&mut self, sql: &str, storage: &ObjectStorage) {
        let place = place_of(sql);
        let head = sql.split(" ON CLUSTER").next().unwrap_or_default();
        let mut named = names(head).into_iter();
        let database = named.next().unwrap_or_default();
        let excluded: Vec<String> = named.collect();
        let is_structure_only = sql.contains("structure_only = 1");
        let mut tables = self.databases.get(&database).cloned().unwrap_or_default();
        tables.retain(|table, _| !excluded.contains(table));
        let files = tables.len() as u64;
        if self.started(sql, "BACKUP_CREATED", files, files * 1000) {
            storage.write(&format!("{place}.backup"), "<config/>");
            storage.write(&format!("{place}data/1.bin"), "telemetry");
            if is_structure_only {
                tables.values_mut().flatten().for_each(|rows| *rows = 0);
            }
            self.backups.insert(place, tables);
        }
    }

    fn restore(&mut self, sql: &str) {
        let head = sql.split(" ON CLUSTER").next().unwrap_or_default();
        let database = names(head).pop().unwrap_or_default();
        let mut tables = self
            .backups
            .get(&place_of(sql))
            .cloned()
            .unwrap_or_default();
        let files = tables.len() as u64;
        if self.started(sql, "RESTORED", files, files * 1000) {
            if sql.contains("structure_only = 1") {
                tables.values_mut().flatten().for_each(|rows| *rows = 0);
            }
            self.databases.insert(database, tables);
        }
    }

    fn select(&mut self, sql: &str) -> Vec<Value> {
        let database = between(sql, "database = '", '\'').unwrap_or_default();
        let tables = self.databases.get(database);
        let rows = tables
            .into_iter()
            .flat_map(Tables::values)
            .flatten()
            .sum::<u64>();
        if sql.contains("system.backups") {
            let id = between(sql, "id = '", '\'').unwrap_or_default();
            let answers = self.operations.entry(id.to_string()).or_default();
            return match answers.len() {
                0 | 1 => answers.front().cloned(),
                _ => answers.pop_front(),
            }
            .unwrap_or_default();
        }
        if sql.contains("system.disks") {
            let disks = u64::from(self.free_space.is_some());
            return vec![json!({ "bytes": self.free_space.unwrap_or_default(), "disks": disks })];
        }
        if sql.contains("engine = 'MaterializedView'") {
            return tables
                .into_iter()
                .flatten()
                .filter(|(_, rows)| rows.is_none())
                // What defines it is not this user's to see.
                .map(|(name, _)| json!({ "name": name, "create_table_query": "" }))
                .collect();
        }
        let count = match between(sql, "name = '", '\'') {
            Some(name) => u64::from(self.databases.contains_key(name)),
            None if sql.contains("sum(total_rows)") => rows,
            None => tables.map_or(0, |tables| tables.len() as u64),
        };
        vec![json!({ "version": "26.7.1", "bytes": rows * 100, "count": count })]
    }

    /// The baseline's own questions, as tab-separated values: one host, this one, with nothing
    /// in the database but what is there.
    fn inspect(&self, sql: &str) -> Option<String> {
        if sql.contains("system.clusters") {
            return Some("1\t1".to_string());
        }
        if sql.contains("LEFT JOIN system.columns") || sql.contains("FORMAT TSVRaw") {
            return Some(String::new());
        }
        sql.starts_with("SELECT count() FROM").then(|| {
            let name = between(sql, "name = '", '\'').unwrap_or_default();
            u64::from(self.databases.contains_key(name)).to_string()
        })
    }

    fn run(&mut self, sql: &str, storage: &ObjectStorage) -> String {
        let named = names(sql);
        match sql.split(' ').next().unwrap_or_default() {
            "BACKUP" => self.backup(sql, storage),
            "RESTORE" => self.restore(sql),
            "RENAME" => {
                if let (Some(from), Some(to)) = (named.first(), named.get(1)) {
                    let tables = self.databases.remove(from).unwrap_or_default();
                    self.databases.insert(to.clone(), tables);
                    let again = self.made_again.take_if(|made| &made.0 == from);
                    self.databases.extend(again);
                }
            }
            "DROP" => {
                let database = named.first().cloned().unwrap_or_default();
                match named.get(1) {
                    Some(view) => {
                        self.databases.entry(database).or_default().remove(view);
                    }
                    None => {
                        self.databases.remove(&database);
                    }
                }
            }
            "CREATE" => {
                // `CREATE TABLE IF NOT EXISTS <database>.<table> ON CLUSTER ...`.
                let name = between(sql, "IF NOT EXISTS ", ' ').unwrap_or_default();
                let (database, table) = name.split_once('.').unwrap_or((name, ""));
                let rows = (!sql.starts_with("CREATE MATERIALIZED")).then_some(0);
                let tables = self.databases.entry(database.to_string()).or_default();
                if !table.is_empty() {
                    tables.entry(table.to_string()).or_insert(rows);
                }
            }
            "SELECT" => {
                if let Some(text) = self.inspect(sql) {
                    return text;
                }
                let rows = self.select(sql);
                return rows.iter().map(|row| format!("{row}\n")).collect();
            }
            _ => {}
        }
        String::new()
    }
}

/// The key of the folder a `BACKUP` or a `RESTORE` names: `S3('http://host/bucket/<key>', ...)`.
fn place_of(sql: &str) -> String {
    let url = between(sql, "S3('", '\'').unwrap_or_default();
    url.splitn(5, '/').nth(4).unwrap_or_default().to_string()
}

async fn answer(State(server): State<FakeClickhouse>, sql: String) -> Response {
    let mut held = server.held.lock();
    held.statements.push(sql.clone());
    let failure = held
        .failures
        .iter_mut()
        .find(|(statement, times, _)| *times > 0 && sql.starts_with(statement.as_str()));
    if let Some((_, times, error)) = failure {
        *times -= 1;
        return (StatusCode::INTERNAL_SERVER_ERROR, error.clone()).into_response();
    }
    held.run(&sql, &server.storage).into_response()
}
