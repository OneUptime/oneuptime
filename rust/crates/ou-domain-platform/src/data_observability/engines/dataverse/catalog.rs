//! Dataverse column metadata parsing, warning descriptions, and CatalogSession implementation.

use super::*;
use crate::data_observability::asset_facts::{asset_kind, data_table_key, DataAssetColumn};
use crate::data_observability::check_planner::CheckLimits;
use crate::data_observability::collection::ApprovedHosts;
use crate::data_observability::dataverse_tables::read_watched_dataverse_tables;
use crate::data_observability::engines::http::{as_sentence, EngineError};
use crate::data_observability::engines::sql_server::{tiberius_row, DATAVERSE_SQL_TIMEOUT};
use crate::data_observability::engines::{
    read_lookback, seconds_since, CatalogRead, CatalogSession, RawColumn, RawTable, UnwatchedTable,
    APPLICATION_NAME, CONNECT_TIMEOUT, MAX_COLUMN_NAME_LENGTH, MAX_COLUMN_TYPE_LENGTH,
};
use crate::data_observability::js::clamp_utf16;
use crate::data_observability::skipped_tables::{
    fingerprint_of, SkippedTable, SkippedTableMemory, SkippedTableRead,
};
use crate::data_observability::table_health::{
    is_excluded, read_exclusions, TableHealthCollectOptions,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_database_agent::rows::Row;
use ou_security_connectors::transport::ConnectorTransport;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tiberius::{AuthMethod, Client as TdsClient, Config as TdsConfig, EncryptionLevel};
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt as _};

/// Normalizes a Dataverse attribute's type (`readDataverseColumnType`).
pub fn read_dataverse_column_type(attribute: &Value) -> String {
    let named = attribute
        .get("AttributeTypeName")
        .and_then(|v| v.get("Value"))
        .and_then(Value::as_str)
        .map(|s| clamp_utf16(s.trim(), MAX_COLUMN_TYPE_LENGTH).into_owned())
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

/// Converts Dataverse attribute definitions into [`RawColumn`]s (`readDataverseColumns`).
pub fn read_dataverse_columns(table: &str, attributes: &[Value]) -> Vec<RawColumn> {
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
            .map(|s| clamp_utf16(s.trim(), 40).into_owned())
            .unwrap_or_default();
        let col_num = attr
            .get("ColumnNumber")
            .and_then(|v| v.as_i64())
            .filter(|&n| n > 0);
        columns.push(RawColumn {
            schema: DATAVERSE_SCHEMA.to_string(),
            table: table.to_string(),
            column: DataAssetColumn {
                name,
                data_type: read_dataverse_column_type(attr),
                is_nullable: required != "SystemRequired",
                position: col_num.map_or((index + 1) as u64, |n| n as u64),
            },
        });
    }
    columns
}

/// Formats a Dataverse TDS SQL connection error (`describeDataverseSqlError`).
pub fn describe_dataverse_sql_error(is_login_refused: bool, message: &str) -> String {
    let short = as_sentence(&clamp_utf16(message.trim(), 80));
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
    clamp_utf16(err.reason_or_message(), MAX_DATAVERSE_REASON_LENGTH).into_owned()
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
pub fn describe_skipped_dataverse_tables(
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
    let reason = clamp_utf16(&skipped[0].reason, MAX_DATAVERSE_REASON_LENGTH);
    Some(format!(
        "{what} of {} could not be read ({}): {reason}",
        count_dataverse_tables(names.len()),
        name_dataverse_tables(&names)
    ))
}

/// Formats a warning for previously refused tables skipped until next retry
/// (`describeWaitingDataverseTables`).
pub fn describe_waiting_dataverse_tables(waiting: &[SkippedTable]) -> Option<String> {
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

/// Microsoft Dataverse catalog session (`DataverseCatalog`).
pub struct DataverseCatalog {
    api: DataverseApi,
    approved: ApprovedHosts,
    transport: Arc<dyn ConnectorTransport>,
    tds_client: Option<TdsClient<Compat<TcpStream>>>,
    is_throttled: bool,
}

impl DataverseCatalog {
    pub async fn open(
        connection_string: &str,
        approved: ApprovedHosts,
        transport: Arc<dyn ConnectorTransport>,
    ) -> Result<Self, EngineError> {
        let connection = read_dataverse_connection(connection_string)?;
        Ok(Self {
            api: DataverseApi::new(connection, Arc::clone(&transport)),
            approved,
            transport,
            tds_client: None,
            is_throttled: false,
        })
    }

    #[cfg(test)]
    pub fn from_api(
        api: DataverseApi,
        approved: ApprovedHosts,
        transport: Arc<dyn ConnectorTransport>,
    ) -> Self {
        Self {
            api,
            approved,
            transport,
            tds_client: None,
            is_throttled: false,
        }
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
                                changed_at.map(|dt| seconds_since(dt, now)),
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

    async fn read_columns(
        &mut self,
        watched: &[DataverseTable],
        max_columns: usize,
        warnings: &mut Vec<String>,
        memory: &mut SkippedTableMemory,
    ) -> Option<(Vec<RawColumn>, HashSet<String>)> {
        let read = SkippedTableRead::Columns;
        let names: Vec<String> = watched.iter().map(|t| t.logical_name.clone()).collect();
        memory.keep_only(read, &names);
        if self.is_throttled || watched.is_empty() {
            return None;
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
                            return None;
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
                return None;
            }
        }

        for name in &answered {
            memory.answered(name, read);
        }
        remember_refusals(memory, read, &skipped, !definitions.is_empty());
        if let Some(warning) = describe_skipped_dataverse_tables("The columns", &skipped) {
            warnings.push(warning);
        }

        let mut columns = Vec::new();
        let mut tables = HashSet::new();
        for table in watched {
            let Some(attrs) = definitions.get(&table.logical_name) else {
                continue;
            };
            tables.insert(table.logical_name.clone());
            for col in read_dataverse_columns(&table.logical_name, attrs) {
                if columns.len() < max_columns {
                    columns.push(col);
                }
            }
        }
        Some((columns, tables))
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

    async fn open_sql(&mut self) -> Result<&mut TdsClient<Compat<TcpStream>>, EngineError> {
        if self.tds_client.is_none() {
            let token = self.api.get_access_token().await?;
            let host = self.api.host().to_string();
            let connect_addr = self
                .approved
                .addresses_of(&host)
                .and_then(|a| a.first().copied());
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
                    let tcp = match connect_addr {
                        Some(ip) => TcpStream::connect((ip, port)).await,
                        None => TcpStream::connect((host.as_str(), port)).await,
                    }
                    .map_err(|e| (true, false, e.to_string()))?;
                    let _ = tcp.set_nodelay(true);
                    TdsClient::connect(config, tcp.compat_write())
                        .await
                        .map_err(|e| {
                            let msg = e.to_string();
                            let is_login = matches!(&e, tiberius::error::Error::Server(s) if s.code() == 18456)
                                || msg.to_lowercase().contains("login failed");
                            let is_net = matches!(&e, tiberius::error::Error::Io { .. });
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
}

#[async_trait]
impl CatalogSession for DataverseCatalog {
    async fn read(
        &mut self,
        options: &TableHealthCollectOptions,
    ) -> Result<CatalogRead, EngineError> {
        let now = Utc::now();
        let mut warnings = Vec::new();
        let excluded = read_exclusions(&options.exclusions);
        let mut named: Vec<String> = self.api.named_tables().to_vec();
        for name in &options.watched_tables {
            if !named.contains(name) {
                named.push(name.clone());
            }
        }
        // Also support raw JSON/list normalization when called directly.
        if !options.watched_tables.is_empty() {
            let normalized = read_watched_dataverse_tables(Some(&Value::Array(
                options
                    .watched_tables
                    .iter()
                    .map(|s| Value::String(s.clone()))
                    .collect(),
            )));
            for name in normalized {
                if !named.contains(&name) {
                    named.push(name);
                }
            }
        }

        let listed = self.list_definitions(&mut warnings, &named).await?;
        let fingerprint = if listed.is_partial {
            None
        } else {
            Some(self.compute_fingerprint(&listed.definitions, &named))
        };
        let mut memory = SkippedTableMemory::new(options.skipped_tables.as_ref(), fingerprint, now);

        let selection = select_dataverse_tables(&listed.definitions, &named);
        let unknown_names: Vec<String> = selection
            .unknown_names
            .iter()
            .filter(|name| !listed.unread.contains(name.as_str()))
            .cloned()
            .collect();
        if !unknown_names.is_empty() {
            let head = unknown_names
                .iter()
                .take(20)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            let ellipsis = if unknown_names.len() > 20 {
                ", ..."
            } else {
                ""
            };
            warnings.push(format!(
                "Tables named to watch that this environment does not have, or that cannot be watched: {head}{ellipsis}."
            ));
        }

        let watched: Vec<DataverseTable> = selection
            .tables
            .into_iter()
            .filter(|t| !is_excluded(DATAVERSE_SCHEMA, &t.logical_name, &excluded))
            .take(options.max_tables)
            .collect();

        let is_column_read = read_lookback(options) > 0;
        let waiting = Self::waiting_of(&memory, &watched, is_column_read);
        let rows = self.read_rows(&watched, &mut warnings, &mut memory).await;
        let changes = if self.is_throttled {
            HashMap::new()
        } else {
            self.read_changes(&watched, now, &mut warnings, &mut memory)
                .await
        };
        let column_read = if is_column_read {
            self.read_columns(&watched, options.max_columns, &mut warnings, &mut memory)
                .await
        } else {
            None
        };

        if let Some(waiting_warn) = describe_waiting_dataverse_tables(&waiting) {
            warnings.push(waiting_warn);
        }

        let mut columns_unknown = HashSet::new();
        let tables: Vec<RawTable> = watched
            .iter()
            .map(|table| {
                let is_columns_read = column_read
                    .as_ref()
                    .is_some_and(|(_, read_tables)| read_tables.contains(&table.logical_name));
                if !is_columns_read {
                    columns_unknown.insert(data_table_key(DATAVERSE_SCHEMA, &table.logical_name));
                }
                RawTable {
                    schema: DATAVERSE_SCHEMA.to_string(),
                    name: table.logical_name.clone(),
                    kind: asset_kind::TABLE.to_string(),
                    estimated_rows: rows.get(&table.logical_name).copied(),
                    size_in_bytes: None,
                    write_count: None,
                    seconds_since_change: changes.get(&table.logical_name).copied().flatten(),
                    read_count: None,
                    seconds_since_read: None,
                    columns_are_inferred: false,
                    is_change_time_from_data: true,
                    columns_not_read: !is_columns_read,
                    entity_set_name: Some(table.entity_set_name.clone()),
                }
            })
            .collect();

        let unwatched_tables = if listed.is_partial {
            None
        } else {
            Some(
                selection
                    .unwatched_names
                    .into_iter()
                    .map(|name| UnwatchedTable {
                        schema: DATAVERSE_SCHEMA.to_string(),
                        name,
                    })
                    .collect(),
            )
        };

        Ok(CatalogRead {
            tables,
            columns: column_read.map(|(cols, _)| cols).unwrap_or_default(),
            warnings,
            seconds_since_stats_reset: None,
            columns_unknown,
            is_table_list_partial: listed.is_partial,
            skipped_tables: Some(memory.to_skipped_tables()),
            unwatched_tables,
        })
    }

    async fn read_aggregate(
        &mut self,
        sql: &str,
        params: &[String],
        _limits: Option<&CheckLimits>,
    ) -> Result<Vec<Row>, EngineError> {
        let statement = inline_dataverse_sql_parameters(sql, params)?;
        let client = self.open_sql().await?;
        let fut = async {
            let rows = client
                .simple_query(statement)
                .await?
                .into_first_result()
                .await?;
            Ok::<Vec<Row>, tiberius::error::Error>(rows.iter().map(tiberius_row).collect())
        };
        match tokio::time::timeout(DATAVERSE_SQL_TIMEOUT, fut).await {
            Ok(Ok(rows)) => Ok(rows),
            Ok(Err(err)) => Err(EngineError::plain(err.to_string())),
            Err(_) => Err(EngineError::plain("Dataverse SQL statement timed out.")),
        }
    }

    async fn close(mut self: Box<Self>) {
        if let Some(client) = self.tds_client.take() {
            let _ = tokio::time::timeout(CONNECT_TIMEOUT, client.close()).await;
        }
    }
}

impl std::fmt::Debug for DataverseCatalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DataverseCatalog")
            .field("api", &self.api)
            .finish_non_exhaustive()
    }
}
