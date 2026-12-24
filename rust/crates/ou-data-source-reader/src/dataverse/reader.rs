//! One collection of a Dataverse environment (`DataverseCatalog`): its watched tables, and the
//! queries of checks over its SQL endpoint.

use super::*;
use crate::skipped_tables::{
    fingerprint_of, SkippedTable, SkippedTableMemory, SkippedTableRead, SkippedTables,
};
use crate::sql_server::tiberius_row;
use ou_database_agent::rows::{is_table_excluded, read_exclusions, Row};
use ou_database_agent::session::{APPLICATION_NAME, CONNECT_TIMEOUT};
use ou_database_agent::work::DatabaseAgentColumn;
use ou_http_kit::connect_to_one_of;
use std::net::{IpAddr, SocketAddr};
use tiberius::error::Error as TdsError;
use tiberius::{AuthMethod, Client as TdsClient, Config as TdsConfig, EncryptionLevel};
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt as _};

/// The longest column name kept.
const MAX_COLUMN_NAME_LENGTH: usize = 240;
/// The longest column type kept.
const MAX_COLUMN_TYPE_LENGTH: usize = 120;
/// The most names one warning lists of those the environment does not have.
const MAX_UNKNOWN_NAMES_IN_WARNING: usize = 20;

/// What a collection asks of an environment.
#[derive(Debug, Clone, Copy)]
pub struct DataverseReadOptions<'a> {
    /// The most tables.
    pub max_tables: usize,
    /// The most columns, of all tables together.
    pub max_columns: usize,
    /// The tables to leave out.
    pub exclusions: &'a [String],
    /// The tables somebody named to watch, beside those the connection names.
    pub watched_tables: &'a [String],
    /// The tables refused at earlier collections.
    pub skipped_tables: Option<&'a SkippedTables>,
    /// Whether to read the columns too. They take many requests, so not every collection does.
    pub reads_columns: bool,
}

/// One watched table, as a collection read it.
#[derive(Debug, Clone, PartialEq)]
pub struct DataverseTableRead {
    /// Its logical name.
    pub name: String,
    /// Its name in the Web API's addresses.
    pub entity_set_name: String,
    /// How many rows it has; none when they were not counted.
    pub estimated_rows: Option<u64>,
    /// How long ago its newest row changed; none when that was not read.
    pub seconds_since_change: Option<u64>,
    /// Its columns; none when they were not read.
    pub columns: Option<Vec<DatabaseAgentColumn>>,
}

/// What a collection read of an environment.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DataverseRead {
    /// The watched tables, by name.
    pub tables: Vec<DataverseTableRead>,
    /// What could not be read, and why.
    pub warnings: Vec<String>,
    /// Whether Dataverse did not list every table: then none is known to be gone.
    pub is_partial: bool,
    /// The tables refused so far, for the next collection; none when no table is refused.
    pub skipped_tables: Option<SkippedTables>,
    /// The environment's tables that are not watched; none when it did not list every table.
    pub unwatched_tables: Option<Vec<String>>,
}

/// Normalizes a Dataverse attribute's type (`readDataverseColumnType`).
pub(super) fn read_dataverse_column_type(attribute: &Value) -> String {
    let named = attribute
        .get("AttributeTypeName")
        .and_then(|v| v.get("Value"))
        .and_then(Value::as_str)
        .map(|s| js::substring(s.trim(), MAX_COLUMN_TYPE_LENGTH))
        .unwrap_or_default();
    let raw = if !named.is_empty() {
        named.strip_suffix("Type").unwrap_or(&named).to_string()
    } else {
        read_text_bounded(attribute.get("AttributeType"), MAX_COLUMN_TYPE_LENGTH)
    };
    if raw.is_empty() {
        "unknown".to_string()
    } else {
        raw.to_lowercase()
    }
}

/// A table's columns, of its attributes' definitions (`readDataverseColumns`).
fn read_dataverse_columns(attributes: &[Value]) -> Vec<DatabaseAgentColumn> {
    let mut columns = Vec::new();
    for (index, attr) in attributes.iter().enumerate() {
        let name =
            read_text_bounded(attr.get("LogicalName"), MAX_COLUMN_NAME_LENGTH).to_lowercase();
        let attribute_of = attr
            .get("AttributeOf")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if name.is_empty()
            || attr.get("IsValidForRead").and_then(Value::as_bool) == Some(false)
            || !attribute_of.is_empty()
        {
            continue;
        }
        let required = attr
            .get("RequiredLevel")
            .and_then(|v| v.get("Value").or(Some(v)))
            .and_then(Value::as_str)
            .map(|s| js::substring(s.trim(), 40))
            .unwrap_or_default();
        let col_num = attr
            .get("ColumnNumber")
            .and_then(|v| v.as_i64())
            .filter(|&n| n > 0);
        columns.push(DatabaseAgentColumn {
            name,
            data_type: read_dataverse_column_type(attr),
            is_nullable: required != "SystemRequired",
            position: col_num.map_or((index + 1) as u64, |n| n as u64),
        });
    }
    columns
}

/// Formats a Dataverse TDS SQL connection error (`describeDataverseSqlError`).
pub(super) fn describe_dataverse_sql_error(is_login_refused: bool, message: &str) -> String {
    let short = as_sentence(&js::substring(message.trim(), 80));
    if is_login_refused {
        format!(
            "Dataverse's SQL endpoint refused the app: {short} Checks run on the TDS endpoint: turn it on, and where user level access control is on, give the app's role the Allow user to access TDS endpoint privilege."
        )
    } else {
        format!(
            "Dataverse's SQL endpoint could not be reached: {short} Checks run on the TDS endpoint, on port 1433 or 5558; table health does not need it."
        )
    }
}

fn dataverse_reason_of(err: &EngineError) -> String {
    js::substring(err.reason_or_message(), MAX_DATAVERSE_REASON_LENGTH)
}

fn count_dataverse_tables(count: usize) -> String {
    if count == 1 {
        "1 table".to_string()
    } else {
        format!("{count} tables")
    }
}

fn name_dataverse_tables(names: &[String]) -> String {
    let head = names
        .iter()
        .take(MAX_TABLES_NAMED_IN_WARNING)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if names.len() > MAX_TABLES_NAMED_IN_WARNING {
        format!("{head}, ...")
    } else {
        head
    }
}

/// Formats a warning for skipped Dataverse tables (`describeSkippedDataverseTables`).
pub(super) fn describe_skipped_dataverse_tables(
    what: &str,
    skipped: &[DataverseSkippedTables],
) -> Option<String> {
    let names: Vec<String> = skipped
        .iter()
        .flat_map(|s| s.logical_names.iter().cloned())
        .collect();
    if names.is_empty() {
        return None;
    }
    let reason = js::substring(&skipped[0].reason, MAX_DATAVERSE_REASON_LENGTH);
    Some(format!(
        "{what} of {} could not be read ({}): {reason}",
        count_dataverse_tables(names.len()),
        name_dataverse_tables(&names)
    ))
}

/// Formats a warning for previously refused tables skipped until next retry
/// (`describeWaitingDataverseTables`).
pub(super) fn describe_waiting_dataverse_tables(waiting: &[SkippedTable]) -> Option<String> {
    let mut names = Vec::new();
    let mut seen = HashSet::new();
    for entry in waiting {
        if seen.insert(entry.table.clone()) {
            names.push(entry.table.clone());
        }
    }
    if names.is_empty() {
        return None;
    }
    if names.len() == 1 {
        Some(format!(
            "1 table Dataverse refused before is skipped until its next try ({}). Collect Now asks it again at once.",
            name_dataverse_tables(&names)
        ))
    } else {
        Some(format!(
            "{} tables Dataverse refused before are skipped until their next try ({}). Collect Now asks them again at once.",
            names.len(),
            name_dataverse_tables(&names)
        ))
    }
}

fn remember_refusals(
    memory: &mut SkippedTableMemory,
    read: SkippedTableRead,
    skipped: &[DataverseSkippedTables],
    has_answered: bool,
) {
    if !has_answered {
        return;
    }
    for entry in skipped {
        if entry.logical_names.len() == 1 {
            memory.refused(&entry.logical_names[0], read, &entry.reason);
        }
    }
}

struct DataverseDefinitionList {
    definitions: Vec<Value>,
    is_partial: bool,
    unread: HashSet<String>,
}

/// Reads one Dataverse environment: its tables with [`DataverseReader::read`], and a check's query
/// with [`DataverseReader::query`].
pub struct DataverseReader {
    api: DataverseApi,
    transport: Arc<dyn ConnectorTransport>,
    tds_client: Option<TdsClient<Compat<TcpStream>>>,
    is_throttled: bool,
}

impl DataverseReader {
    /// A reader of the environment `connection` names, asked through `transport`.
    pub fn new(connection: DataverseConnection, transport: Arc<dyn ConnectorTransport>) -> Self {
        Self::of(
            DataverseApi::new(connection, Arc::clone(&transport)),
            transport,
        )
    }

    pub(super) fn of(api: DataverseApi, transport: Arc<dyn ConnectorTransport>) -> Self {
        Self {
            api,
            transport,
            tds_client: None,
            is_throttled: false,
        }
    }

    /// The environment's host.
    pub fn host(&self) -> &str {
        self.api.host()
    }

    fn note_throttled(&mut self, error: Option<&EngineError>, warnings: &mut Vec<String>) -> bool {
        let Some(err) = error else {
            return false;
        };
        if !err.is_throttled() {
            return false;
        }
        if !self.is_throttled {
            self.is_throttled = true;
            warnings.push(format!(
                "{} What was not read this time is read at the next collection.",
                err.message
            ));
        }
        true
    }

    async fn list_definitions(
        &mut self,
        warnings: &mut Vec<String>,
        named_tables: &[String],
    ) -> Result<DataverseDefinitionList, EngineError> {
        match self.api.list_tables().await {
            Ok(definitions) => Ok(DataverseDefinitionList {
                definitions,
                is_partial: false,
                unread: HashSet::new(),
            }),
            Err(err) => {
                if !is_server_side_dataverse_error(&err) {
                    return Err(err);
                }
                let mut wanted: Vec<String> = DATAVERSE_CORE_TABLES
                    .iter()
                    .map(|s| (*s).to_string())
                    .collect();
                wanted.extend(named_tables.iter().cloned());
                let named_read = self.api.read_table_definitions(&wanted).await?;
                let mut definitions = named_read.result;
                let mut unread = HashSet::new();
                let mut custom_error: Option<EngineError> = None;

                for entry in &named_read.skipped {
                    for name in &entry.logical_names {
                        unread.insert(name.clone());
                    }
                }

                if let Some(throttle) = named_read.throttle {
                    self.note_throttled(Some(&throttle), warnings);
                    let found: HashSet<String> = definitions
                        .iter()
                        .map(|d| read_text_bounded(d.get("LogicalName"), 200).to_lowercase())
                        .collect();
                    for name in &wanted {
                        if !found.contains(name) {
                            unread.insert(name.clone());
                        }
                    }
                } else {
                    match self.api.list_custom_tables().await {
                        Ok(custom) => definitions.extend(custom),
                        Err(list_err) => {
                            if !self.note_throttled(Some(&list_err), warnings) {
                                custom_error = Some(list_err);
                            }
                        }
                    }
                }

                if definitions.is_empty() {
                    return Err(err);
                }

                warnings.push(format!(
                    "Listing every table failed, so tables were read in smaller requests and none is marked dropped: {}",
                    dataverse_reason_of(&err)
                ));
                if let Some(skipped_warn) =
                    describe_skipped_dataverse_tables("The definitions", &named_read.skipped)
                {
                    warnings.push(skipped_warn);
                }
                if let Some(cerr) = custom_error {
                    warnings.push(format!(
                        "The environment's own custom tables could not be listed: {}",
                        dataverse_reason_of(&cerr)
                    ));
                }

                Ok(DataverseDefinitionList {
                    definitions,
                    is_partial: true,
                    unread,
                })
            }
        }
    }

    pub(super) fn compute_fingerprint(&self, definitions: &[Value], named: &[String]) -> String {
        let mut parts = vec![
            self.api.host().to_string(),
            self.api.client_id().to_string(),
        ];
        let mut sorted_named = named.to_vec();
        sorted_named.sort();
        parts.extend(sorted_named);
        let mut def_keys: Vec<String> = definitions
            .iter()
            .map(|d| {
                format!(
                    "{}:{}",
                    read_text_bounded(d.get("LogicalName"), 200).to_lowercase(),
                    read_text_bounded(d.get("EntitySetName"), 200)
                )
            })
            .collect();
        def_keys.sort();
        parts.extend(def_keys);
        fingerprint_of(&parts)
    }

    async fn read_rows(
        &mut self,
        watched: &[DataverseTable],
        warnings: &mut Vec<String>,
        memory: &mut SkippedTableMemory,
    ) -> HashMap<String, u64> {
        let read = SkippedTableRead::RowCount;
        let counted: Vec<String> = watched
            .iter()
            .filter(|t| is_counted_dataverse_table(t))
            .map(|t| t.logical_name.clone())
            .collect();
        memory.keep_only(read, &counted);
        if counted.is_empty() || self.is_throttled {
            return HashMap::new();
        }
        let mut counts = HashMap::new();
        let mut skipped = Vec::new();
        let mut answered = Vec::new();

        let fresh: Vec<String> = counted
            .iter()
            .filter(|name| !memory.is_remembered(name, read))
            .cloned()
            .collect();
        match self.api.count_rows(&fresh).await {
            Ok(grouped) => {
                counts.extend(grouped.result);
                skipped.extend(grouped.skipped);
                self.note_throttled(grouped.throttle.as_ref(), warnings);

                let due: Vec<String> = counted
                    .iter()
                    .filter(|name| memory.is_due(name, read))
                    .cloned()
                    .collect();
                for name in due {
                    if self.is_throttled {
                        break;
                    }
                    match self.api.count_rows(std::slice::from_ref(&name)).await {
                        Ok(alone) => {
                            counts.extend(alone.result);
                            let alone_skipped_empty = alone.skipped.is_empty();
                            skipped.extend(alone.skipped);
                            if self.note_throttled(alone.throttle.as_ref(), warnings) {
                                break;
                            }
                            if alone_skipped_empty {
                                answered.push(name);
                            }
                        }
                        Err(err) => {
                            if !self.note_throttled(Some(&err), warnings) {
                                warnings.push(format!(
                                    "Row counts were left out: {}",
                                    dataverse_reason_of(&err)
                                ));
                            }
                            return counts;
                        }
                    }
                }
            }
            Err(err) => {
                if !self.note_throttled(Some(&err), warnings) {
                    warnings.push(format!(
                        "Row counts were left out: {}",
                        dataverse_reason_of(&err)
                    ));
                }
                return counts;
            }
        }

        for name in &answered {
            memory.answered(name, read);
        }
        remember_refusals(
            memory,
            read,
            &skipped,
            !counts.is_empty() || !answered.is_empty(),
        );
        if let Some(warning) = describe_skipped_dataverse_tables("The row counts", &skipped) {
            warnings.push(warning);
        }
        counts
    }

    async fn read_changes(
        &mut self,
        watched: &[DataverseTable],
        now: DateTime<Utc>,
        warnings: &mut Vec<String>,
        memory: &mut SkippedTableMemory,
    ) -> HashMap<String, Option<u64>> {
        let read = SkippedTableRead::LastChange;
        let all_names: Vec<String> = watched.iter().map(|t| t.logical_name.clone()).collect();
        memory.keep_only(read, &all_names);

        let asked: Vec<DataverseTable> = watched
            .iter()
            .filter(|t| !memory.is_waiting(&t.logical_name, read))
            .cloned()
            .collect();
        if asked.is_empty() || self.is_throttled {
            return HashMap::new();
        }

        // Prime token once before spawning parallel workers so they all reuse the same token.
        let cached_token = match self.api.get_access_token().await {
            Ok(_) => self.api.access_token.clone(),
            Err(err) => {
                if !self.note_throttled(Some(&err), warnings) {
                    warnings.push(format!(
                        "When {} last changed could not be read ({}): {}",
                        count_dataverse_tables(asked.len()),
                        name_dataverse_tables(
                            &asked
                                .iter()
                                .map(|t| t.logical_name.clone())
                                .collect::<Vec<_>>()
                        ),
                        as_sentence(&dataverse_reason_of(&err))
                    ));
                }
                return HashMap::new();
            }
        };

        struct SharedState {
            next: usize,
            is_throttled: bool,
            throttle_err: Option<EngineError>,
            outages_in_a_row: usize,
            ages: HashMap<String, Option<u64>>,
            answered: Vec<String>,
            failed: Vec<String>,
            refused: Vec<DataverseSkippedTables>,
            first_error: String,
        }

        let shared = Arc::new(Mutex::new(SharedState {
            next: 0,
            is_throttled: self.is_throttled,
            throttle_err: None,
            outages_in_a_row: 0,
            ages: HashMap::new(),
            answered: Vec::new(),
            failed: Vec::new(),
            refused: Vec::new(),
            first_error: String::new(),
        }));

        let workers = DATAVERSE_PARALLEL_READS.min(asked.len());
        let connection = self.api.connection.clone();
        let tenant_id = self.api.tenant_id.clone();
        let transport = Arc::clone(&self.transport);
        let no_sleep = self.api.retry.is_in_outage(); // preserved below via worker helper

        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            let shared = Arc::clone(&shared);
            let asked = asked.clone();
            let mut worker_api = DataverseApi::new(connection.clone(), Arc::clone(&transport));
            worker_api.tenant_id = tenant_id.clone();
            worker_api.access_token = cached_token.clone();
            if no_sleep {
                worker_api = worker_api.without_sleep();
            }
            handles.push(async move {
                loop {
                    let table = {
                        let mut guard = shared.lock().await;
                        if guard.is_throttled
                            || guard.outages_in_a_row >= MAX_DATAVERSE_OUTAGES_IN_A_ROW
                            || guard.next >= asked.len()
                        {
                            break;
                        }
                        let t = asked[guard.next].clone();
                        guard.next += 1;
                        t
                    };

                    match worker_api.read_newest_change(&table.entity_set_name).await {
                        Ok(changed_at) => {
                            let mut guard = shared.lock().await;
                            guard.outages_in_a_row = 0;
                            guard.answered.push(table.logical_name.clone());
                            guard.ages.insert(
                                table.logical_name,
                                changed_at.map(|at| {
                                    u64::try_from((now - at).num_seconds()).unwrap_or_default()
                                }),
                            );
                        }
                        Err(err) if err.is_throttled() => {
                            let mut guard = shared.lock().await;
                            guard.is_throttled = true;
                            if guard.throttle_err.is_none() {
                                guard.throttle_err = Some(err);
                            }
                            break;
                        }
                        Err(err) => {
                            let mut guard = shared.lock().await;
                            let reason = dataverse_reason_of(&err);
                            guard.failed.push(table.logical_name.clone());
                            if guard.first_error.is_empty() {
                                guard.first_error = reason.clone();
                            }
                            if is_table_level_dataverse_error(&err) {
                                guard.outages_in_a_row = 0;
                                guard.refused.push(DataverseSkippedTables {
                                    logical_names: vec![table.logical_name],
                                    reason,
                                });
                            } else {
                                guard.outages_in_a_row += 1;
                            }
                        }
                    }
                }
            });
        }
        futures::future::join_all(handles).await;

        let state = shared.lock().await;
        if let Some(throttle) = &state.throttle_err {
            self.note_throttled(Some(throttle), warnings);
        }
        for name in &state.answered {
            memory.answered(name, read);
        }
        remember_refusals(memory, read, &state.refused, !state.ages.is_empty());

        if !state.failed.is_empty() {
            let unasked = if self.is_throttled {
                0
            } else {
                asked.len().saturating_sub(state.next)
            };
            let unasked_tail = if unasked == 1 {
                " 1 more table was not asked this time.".to_string()
            } else if unasked > 1 {
                format!(" {unasked} more tables were not asked this time.")
            } else {
                String::new()
            };
            warnings.push(format!(
                "When {} last changed could not be read ({}): {}{unasked_tail}",
                count_dataverse_tables(state.failed.len()),
                name_dataverse_tables(&state.failed),
                as_sentence(&state.first_error)
            ));
        }

        state.ages.clone()
    }

    /// The columns of the tables whose definitions answered, by table.
    async fn read_columns(
        &mut self,
        watched: &[DataverseTable],
        max_columns: usize,
        warnings: &mut Vec<String>,
        memory: &mut SkippedTableMemory,
    ) -> HashMap<String, Vec<DatabaseAgentColumn>> {
        let read = SkippedTableRead::Columns;
        let names: Vec<String> = watched.iter().map(|t| t.logical_name.clone()).collect();
        memory.keep_only(read, &names);
        if self.is_throttled || watched.is_empty() {
            return HashMap::new();
        }
        let mut definitions: HashMap<String, Vec<Value>> = HashMap::new();
        let mut skipped = Vec::new();
        let mut answered = Vec::new();

        let fresh: Vec<String> = names
            .iter()
            .filter(|name| !memory.is_remembered(name, read))
            .cloned()
            .collect();
        match self.api.list_columns(&fresh).await {
            Ok(grouped) => {
                definitions.extend(grouped.result);
                skipped.extend(grouped.skipped);
                self.note_throttled(grouped.throttle.as_ref(), warnings);

                let due: Vec<String> = names
                    .iter()
                    .filter(|name| memory.is_due(name, read))
                    .cloned()
                    .collect();
                for name in due {
                    if self.is_throttled {
                        break;
                    }
                    match self.api.list_columns(std::slice::from_ref(&name)).await {
                        Ok(alone) => {
                            definitions.extend(alone.result);
                            let alone_skipped_empty = alone.skipped.is_empty();
                            skipped.extend(alone.skipped);
                            if self.note_throttled(alone.throttle.as_ref(), warnings) {
                                break;
                            }
                            if alone_skipped_empty {
                                answered.push(name);
                            }
                        }
                        Err(err) => {
                            if !self.note_throttled(Some(&err), warnings) {
                                warnings.push(format!(
                                    "Columns were not read this time: {}",
                                    dataverse_reason_of(&err)
                                ));
                            }
                            return HashMap::new();
                        }
                    }
                }
            }
            Err(err) => {
                if !self.note_throttled(Some(&err), warnings) {
                    warnings.push(format!(
                        "Columns were not read this time: {}",
                        dataverse_reason_of(&err)
                    ));
                }
                return HashMap::new();
            }
        }

        for name in &answered {
            memory.answered(name, read);
        }
        remember_refusals(memory, read, &skipped, !definitions.is_empty());
        if let Some(warning) = describe_skipped_dataverse_tables("The columns", &skipped) {
            warnings.push(warning);
        }

        let mut columns = HashMap::new();
        let mut room = max_columns;
        for table in watched {
            let Some(attributes) = definitions.get(&table.logical_name) else {
                continue;
            };
            let mut kept = read_dataverse_columns(attributes);
            kept.truncate(room);
            room -= kept.len();
            columns.insert(table.logical_name.clone(), kept);
        }
        columns
    }

    fn waiting_of(
        memory: &SkippedTableMemory,
        watched: &[DataverseTable],
        is_column_read: bool,
    ) -> Vec<SkippedTable> {
        let names: HashSet<&str> = watched.iter().map(|t| t.logical_name.as_str()).collect();
        memory
            .waiting(None)
            .into_iter()
            .filter(|entry| {
                names.contains(entry.table.as_str())
                    && (entry.read != SkippedTableRead::Columns || is_column_read)
            })
            .collect()
    }

    async fn open_sql(
        &mut self,
        addresses: &[IpAddr],
    ) -> Result<&mut TdsClient<Compat<TcpStream>>, EngineError> {
        if self.tds_client.is_none() {
            if addresses.is_empty() {
                return Err(EngineError::plain(describe_dataverse_sql_error(
                    false,
                    "No address of the environment is known.",
                )));
            }
            let token = self.api.get_access_token().await?;
            let host = self.api.host().to_string();
            let mut last_error: Option<(bool, String)> = None;
            let mut opened: Option<TdsClient<Compat<TcpStream>>> = None;

            for port in self.api.sql_ports() {
                let mut config = TdsConfig::new();
                config.host(&host);
                config.port(port);
                config.application_name(APPLICATION_NAME);
                config.authentication(AuthMethod::aad_token(&token));
                config.encryption(EncryptionLevel::Required);

                let connect_fut = async {
                    let with_port = |&ip| SocketAddr::new(ip, port);
                    let addresses: Vec<SocketAddr> = addresses.iter().map(with_port).collect();
                    let tcp = connect_to_one_of(&addresses)
                        .await
                        .map_err(|e| (true, false, e.to_string()))?;
                    let _ = tcp.set_nodelay(true);
                    TdsClient::connect(config, tcp.compat_write())
                        .await
                        .map_err(|e| {
                            let (is_net, msg) = match &e {
                                TdsError::Io { .. } => (true, e.to_string()),
                                TdsError::Tls(why) => (true, why.clone()),
                                _ => (false, e.to_string()),
                            };
                            let is_login = matches!(&e, TdsError::Server(s) if s.code() == 18456)
                                || msg.to_lowercase().contains("login failed");
                            (is_net, is_login, msg)
                        })
                };

                match tokio::time::timeout(CONNECT_TIMEOUT, connect_fut).await {
                    Ok(Ok(client)) => {
                        opened = Some(client);
                        break;
                    }
                    Ok(Err((is_net, is_login, msg))) => {
                        last_error = Some((is_login, msg));
                        if !is_net {
                            break;
                        }
                    }
                    Err(_) => {
                        last_error = Some((false, "Connecting timed out.".to_string()));
                    }
                }
            }

            let Some(client) = opened else {
                let (is_login, msg) =
                    last_error.unwrap_or((false, "Connection failed.".to_string()));
                return Err(EngineError::plain(describe_dataverse_sql_error(
                    is_login, &msg,
                )));
            };
            self.tds_client = Some(client);
        }

        self.tds_client
            .as_mut()
            .ok_or_else(|| EngineError::plain("Dataverse SQL client was not initialized."))
    }

    /// Reads the watched tables. Only a list of tables that cannot be read at all is an error:
    /// everything else that fails is a warning, and is read at a later collection.
    ///
    /// # Errors
    ///
    /// When the app cannot sign in, or no table can be listed.
    pub async fn read(
        &mut self,
        options: &DataverseReadOptions<'_>,
    ) -> Result<DataverseRead, EngineError> {
        let now = Utc::now();
        let mut warnings = Vec::new();
        let excluded = read_exclusions(options.exclusions);
        let mut named: Vec<String> = self.api.named_tables().to_vec();
        for name in options.watched_tables {
            if !named.contains(name) {
                named.push(name.clone());
            }
        }

        let listed = self.list_definitions(&mut warnings, &named).await?;
        let fingerprint =
            (!listed.is_partial).then(|| self.compute_fingerprint(&listed.definitions, &named));
        let mut memory = SkippedTableMemory::new(options.skipped_tables, fingerprint, now);

        let selection = select_dataverse_tables(&listed.definitions, &named);
        let unknown_names: Vec<&str> = selection
            .unknown_names
            .iter()
            .filter(|name| !listed.unread.contains(name.as_str()))
            .map(String::as_str)
            .collect();
        if !unknown_names.is_empty() {
            let shown = unknown_names.len().min(MAX_UNKNOWN_NAMES_IN_WARNING);
            let ellipsis = if unknown_names.len() > shown {
                ", ..."
            } else {
                ""
            };
            warnings.push(format!(
                "Tables named to watch that this environment does not have, or that cannot be watched: {}{ellipsis}.",
                unknown_names[..shown].join(", ")
            ));
        }

        let watched: Vec<DataverseTable> = selection
            .tables
            .into_iter()
            .filter(|table| !is_table_excluded(DATAVERSE_SCHEMA, &table.logical_name, &excluded))
            .take(options.max_tables)
            .collect();

        let waiting = Self::waiting_of(&memory, &watched, options.reads_columns);
        let rows = self.read_rows(&watched, &mut warnings, &mut memory).await;
        let changes = if self.is_throttled {
            HashMap::new()
        } else {
            self.read_changes(&watched, now, &mut warnings, &mut memory)
                .await
        };
        let mut columns = if options.reads_columns {
            self.read_columns(&watched, options.max_columns, &mut warnings, &mut memory)
                .await
        } else {
            HashMap::new()
        };
        warnings.extend(describe_waiting_dataverse_tables(&waiting));

        let tables = watched
            .into_iter()
            .map(|table| DataverseTableRead {
                estimated_rows: rows.get(&table.logical_name).copied(),
                seconds_since_change: changes.get(&table.logical_name).copied().flatten(),
                columns: columns.remove(&table.logical_name),
                name: table.logical_name,
                entity_set_name: table.entity_set_name,
            })
            .collect();
        Ok(DataverseRead {
            tables,
            warnings,
            is_partial: listed.is_partial,
            skipped_tables: memory.to_skipped_tables(),
            unwatched_tables: (!listed.is_partial).then_some(selection.unwatched_names),
        })
    }

    /// Runs one read-only query of a check over the SQL endpoint, `@p0` standing for the first of
    /// `params`. The connection is opened by the first query, to one of `addresses`: the ones the
    /// caller may reach the environment at.
    ///
    /// # Errors
    ///
    /// When the endpoint cannot be reached, refuses the app, or cannot run the query.
    pub async fn query(
        &mut self,
        sql: &str,
        params: &[String],
        addresses: &[IpAddr],
    ) -> Result<Vec<Row>, EngineError> {
        let statement = inline_dataverse_sql_parameters(sql, params)?;
        let client = self.open_sql(addresses).await?;
        let answered = async {
            let rows = client
                .simple_query(statement)
                .await?
                .into_first_result()
                .await?;
            Ok::<Vec<Row>, TdsError>(rows.iter().map(tiberius_row).collect())
        };
        match tokio::time::timeout(DATAVERSE_SQL_TIMEOUT, answered).await {
            Ok(Ok(rows)) => Ok(rows),
            Ok(Err(err)) => Err(EngineError::plain(err.to_string())),
            Err(_) => Err(EngineError::plain("Dataverse SQL statement timed out.")),
        }
    }

    /// Closes the connection to the SQL endpoint, if a query opened one.
    pub async fn close(self) {
        if let Some(client) = self.tds_client {
            let _ = tokio::time::timeout(CONNECT_TIMEOUT, client.close()).await;
        }
    }
}

impl std::fmt::Debug for DataverseReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DataverseReader")
            .field("api", &self.api)
            .finish_non_exhaustive()
    }
}
