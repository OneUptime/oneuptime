//! What OneUptime AI reads of Data Security, for Ask AI, the chat, an investigation and a repair
//! alike (`Common/Server/Utils/AI/Toolbox/DataSecurityTools.ts`): the data stores, what is wrong
//! with them and who can reach them. Every answer is read as whoever asks, over the whole
//! project, and says which of its rows it gives.
//!
//! What was found in a store is told by which kind of data sits where, and never with a sample of
//! it.

mod access;
mod issues;
mod rows;
mod stores;

use super::ai::input::{DataTypeNamer, CUSTOM_DATA_TYPE_ID_PREFIX};
use async_trait::async_trait;
use ou_ai::read_widgets::shown::cells_with;
use ou_ai::read_widgets::{Column, ReadLabel, ReadWidget, Shown};
use ou_ai::setup_actions::words::{term, Sentence};
use ou_ai::shared_tool_reads::{
    not_allowed, product_is_off, SharedRead, SharedToolReader, NOT_READ_HERE,
};
use ou_ai::tool_serialize::{
    arg_string, parse_node_uuid, saying_what_is_hidden, serialize_rows, Page, Row, HIDE_ALL,
};
use ou_ai::{ReadDetails, ToolExecutionOutcome, ToolResultSerializer};
use ou_db_pg::server_products::{product_off_message, ProductKey, ServerProducts};
use ou_db_pg::{find_table, DbError, InteractionProps, PgRow, PgService};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

/// More data types of its own than a project has.
const MOST_OWN_DATA_TYPES: u32 = 10_000;
/// The most rows one answer gives.
const MOST_ROWS: u32 = 50;

/// Data Security's words in a table, as its pages say them (`AI_READ_DATA_SECURITY_TERMS`): how
/// sensitive and how exposed a store is, an issue's severity and status, how much an access
/// allows, and the kinds of store that are OneUptime's own telemetry. A cloud's kind of store is
/// a product's name: data.
const WORDS: [&str; 25] = [
    "Restricted",
    "Confidential",
    "Internal",
    "Public",
    "Other accounts",
    "Internet reachable",
    "Private",
    "Unknown",
    "Not checked yet",
    "Can't be checked",
    "Critical",
    "High",
    "Medium",
    "Low",
    "Resolved",
    "Accepted",
    "Not an issue",
    "Read",
    "Write",
    "Admin",
    "Logs",
    "Traces",
    "Exceptions",
    "Session Replays",
    "AI Conversations",
];
/// The columns that hold one of them.
const WORD_COLUMNS: [&str; 6] = [
    "kind",
    "sensitivity",
    "exposure",
    "severity",
    "status",
    "level",
];

/// The reads of Data Security, on a server that may have the product switched off.
#[derive(Debug, Clone, Default)]
pub struct DataSecurityReads {
    products: Option<ServerProducts>,
}

impl DataSecurityReads {
    /// The reads on a server that switches off some of `products`. The default keeps every one on.
    pub fn of(products: ServerProducts) -> Self {
        Self {
            products: Some(products),
        }
    }
}

#[async_trait]
impl SharedToolReader for DataSecurityReads {
    async fn read(&self, read: SharedRead<'_>) -> Result<ToolExecutionOutcome, String> {
        let Some(asked) = Asked::named(read.tool_name) else {
            return Err(NOT_READ_HERE.to_string());
        };
        if let Some(products) = &self.products {
            if let Some(off) = products.first_off(&[ProductKey::DataSecurity]).await {
                return Ok(product_is_off(product_off_message(off)));
            }
        }
        let reads = Reads {
            service: read.service,
            pool: read.pool,
            project_id: read.project_id,
            props: read.props,
        };
        match asked.answered(reads, read.arguments).await {
            Ok(answer) => Ok(answer.told()),
            Err(
                refused @ (DbError::NotAuthorized(_)
                | DbError::Forbidden(_)
                | DbError::PaymentRequired(_)),
            ) => Ok(not_allowed(read.tool_name, refused.to_string())),
            Err(error) => Err(error.to_string()),
        }
    }
}

/// Which of the reads a tool asks for.
#[derive(Debug, Clone, Copy)]
enum Asked {
    Stores,
    Issues,
    Access,
}

impl Asked {
    fn named(tool_name: &str) -> Option<Self> {
        Some(match tool_name {
            "query_data_stores" => Self::Stores,
            "query_data_security_issues" => Self::Issues,
            "query_data_store_access" => Self::Access,
            _ => return None,
        })
    }

    async fn answered(
        self,
        reads: Reads<'_>,
        args: &Map<String, Value>,
    ) -> Result<Answer, DbError> {
        match self {
            Self::Stores => stores::query_data_stores(reads, args).await,
            Self::Issues => issues::query_data_security_issues(reads, args).await,
            Self::Access => access::query_data_store_access(reads, args).await,
        }
    }
}

/// What an answer is read through: one project's records, as whoever asks may read them.
#[derive(Clone, Copy)]
struct Reads<'a> {
    service: &'a PgService,
    pool: &'a PgPool,
    project_id: Uuid,
    props: &'a InteractionProps,
}

impl Reads<'_> {
    /// `query` in the project alone: OneUptime itself may read every project.
    fn in_project(&self, mut query: Map<String, Value>) -> Map<String, Value> {
        query.insert("projectId".to_string(), json!(self.project_id.to_string()));
        query
    }

    /// The records of `table` that `query` takes, the greatest `sort` first.
    async fn records(
        &self,
        table: &str,
        query: Map<String, Value>,
        select: &Map<String, Value>,
        sort: Option<&str>,
        page: Page,
    ) -> Result<Vec<PgRow>, DbError> {
        let sort = sort.map(|column| fields(json!({ column: "DESC" })));
        let found = self
            .service
            .find_by(
                table_named(table)?,
                self.in_project(query),
                Some(select),
                sort.as_ref(),
                u64::from(page.skip),
                page.limit,
                self.props,
                false,
            )
            .await?;
        Ok(found.rows)
    }

    /// The record `id` of `table`; none when it is not there, or not for whoever asks.
    async fn record(
        &self,
        table: &str,
        id: Uuid,
        select: &Map<String, Value>,
    ) -> Result<Option<PgRow>, DbError> {
        let query = fields(json!({ "_id": id.to_string() }));
        let found = self
            .records(table, query, select, None, Page::first(1))
            .await?;
        Ok(found.into_iter().next())
    }

    /// How many records of `table` `query` takes.
    async fn count(&self, table: &str, query: Map<String, Value>) -> Result<u64, DbError> {
        let counted = self
            .service
            .count_by(
                table_named(table)?,
                self.in_project(query),
                None,
                self.props,
                false,
            )
            .await?;
        Ok(counted.count)
    }
}

/// The names of the data types an answer tells of. A project's own are read once, and only when
/// one is asked for or found.
struct DataTypes<'a> {
    reads: Reads<'a>,
    built_in: DataTypeNamer,
    own: Option<DataTypeNamer>,
}

impl<'a> DataTypes<'a> {
    fn of(reads: Reads<'a>) -> Self {
        Self {
            reads,
            built_in: DataTypeNamer::without_custom_types(),
            own: None,
        }
    }

    /// The project's own beside the built-in ones; those alone for whoever may not read its own.
    async fn with_own(&mut self) -> Result<&DataTypeNamer, DbError> {
        let namer = match self.own.take() {
            Some(namer) => namer,
            None => {
                let select = columns(&["_id", "name"]);
                let own = self
                    .reads
                    .records(
                        "DataSecurityCustomDataType",
                        Map::new(),
                        &select,
                        None,
                        Page::first(MOST_OWN_DATA_TYPES),
                    )
                    .await;
                readable(own)?.map_or_else(DataTypeNamer::without_custom_types, |own| {
                    let names: HashMap<String, String> = own
                        .iter()
                        .map(|own| {
                            let id = format!("{CUSTOM_DATA_TYPE_ID_PREFIX}{}", text(own, "_id"));
                            (id, text(own, "name").to_string())
                        })
                        .collect();
                    DataTypeNamer::new(names)
                })
            }
        };
        Ok(self.own.insert(namer))
    }

    /// Names every one of `ids`.
    async fn naming(&mut self, ids: &[String]) -> Result<&DataTypeNamer, DbError> {
        let has_own = ids
            .iter()
            .any(|id| id.starts_with(CUSTOM_DATA_TYPE_ID_PREFIX));
        match has_own || self.own.is_some() {
            true => self.with_own().await,
            false => Ok(&self.built_in),
        }
    }

    /// The ids of the data type somebody calls `text`.
    async fn called(&mut self, text: &str) -> Result<Vec<String>, DbError> {
        let mut found = self.built_in.find_ids(text);
        if found.is_empty() {
            found = self.with_own().await?.find_ids(text);
        }
        match found.is_empty() {
            true => Err(bad_data(format!(
                "No data type you can read is called \"{text}\". dataType takes a data type's id or name, such as credit-card-number or Email address."
            ))),
            false => Ok(found),
        }
    }
}

/// An answer as it is put together: its rows, each redacted, and OneUptime's own words between.
#[derive(Debug, Default)]
struct Told {
    text: String,
    redaction_count: usize,
    is_truncated: bool,
}

impl Told {
    fn rows(rows: &[Row]) -> Self {
        let mut told = Self::default();
        told.add_rows(rows);
        told
    }

    fn add(&mut self, words: &str) {
        self.text.push_str(words);
    }

    fn add_rows(&mut self, rows: &[Row]) {
        let serialized = serialize_rows(rows, HIDE_ALL);
        self.text.push_str(&serialized.text);
        self.redaction_count += serialized.redaction_count;
        self.is_truncated |= serialized.is_truncated;
    }
}

/// What a read found.
#[derive(Debug)]
struct Answer {
    /// What was read, as its source says it.
    label: Sentence,
    told: Told,
    row_count: usize,
    /// The dashboard's page that shows it.
    target: Value,
    /// What is shown of it under an answer.
    widget: Option<ReadWidget>,
}

impl Answer {
    /// The `rows` of one page of `total`.
    fn page_of(label: Sentence, page: Page, rows: &[Row], total: u64, target: Value) -> Self {
        let mut told = Told::rows(rows);
        told.text = page.saying_which_rows(rows.len(), total, &told.text);
        told.is_truncated |= total > rows.len() as u64;
        Self {
            label,
            told,
            row_count: rows.len(),
            target,
            widget: None,
        }
    }

    /// With its rows as a table under the answer, which opens the page that shows them all.
    fn with_table(mut self, title: &Sentence, columns: &[Column], rows: &[Row]) -> Self {
        if !rows.is_empty() {
            let cells = cells_with(rows, columns, in_words);
            let table = ReadWidget::table(title, columns, cells);
            self.widget = Some(table.opening(self.target.clone()));
        }
        self
    }

    /// The answer after a sentence naming what of it whoever asks may not read.
    fn without(mut self, hidden: &[&str]) -> Self {
        self.told.text = saying_what_is_hidden(hidden, self.told.text);
        self
    }

    /// As the model reads it: what was read, then what was found.
    fn told(self) -> ToolExecutionOutcome {
        let called = ReadLabel::from(self.label);
        let label =
            ToolResultSerializer::redact_and_omit_embedded_data(called.text(), HIDE_ALL).text;
        // Words that say what the label may not show are left out with it.
        let words = called.words().filter(|_| label == called.text());
        ToolExecutionOutcome {
            success: true,
            text: format!("{label}\n{}", self.told.text),
            row_count: Some(self.row_count),
            error_message: None,
            details: Some(ReadDetails {
                label,
                words,
                target: Some(self.target),
                redaction_count: self.told.redaction_count,
                is_truncated: self.told.is_truncated,
                widget: self.widget.as_ref().map(ReadWidget::to_json),
            }),
        }
    }
}

/// The cell of the column `key`: a word of Data Security's in the reader's language, a name as
/// it is.
fn in_words(key: &str, value: Value) -> Shown {
    let said = value.as_str().filter(|_| WORD_COLUMNS.contains(&key));
    let word = match (key, said) {
        // The bare word is what a button does.
        ("status", Some("Open")) => Some("Open (status)"),
        (_, said) => WORDS.into_iter().find(|word| Some(*word) == said),
    };
    match word {
        Some(word) => term(word).into(),
        None => value.into(),
    }
}

fn bad_data(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

fn table_named(name: &str) -> Result<&'static ou_schema_ir::PgTableDescriptor, DbError> {
    find_table(name).ok_or_else(|| DbError::Database(format!("{name} is not in the schema.")))
}

/// The fields of a JSON object.
fn fields(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(fields) => fields,
        _ => Map::new(),
    }
}

/// A select of `names`.
fn columns(names: &[&str]) -> Map<String, Value> {
    names
        .iter()
        .map(|name| ((*name).to_string(), json!(true)))
        .collect()
}

/// A filter that takes any of `values` (`Includes`).
fn any_of(values: &[impl serde::Serialize]) -> Value {
    json!({ "_type": "Includes", "value": values })
}

/// A filter that takes what holds `words`, in any case (`Search`).
fn holding(words: &str) -> Value {
    json!({ "_type": "Search", "value": words })
}

/// What was read; none when whoever asks may not read it, which leaves the rest theirs to read.
fn readable<T>(found: Result<T, DbError>) -> Result<Option<T>, DbError> {
    match found {
        Ok(found) => Ok(Some(found)),
        Err(DbError::NotAuthorized(_) | DbError::Forbidden(_)) => Ok(None),
        Err(error) => Err(error),
    }
}

/// The text of a row's column; "" when it has none.
fn text<'a>(row: &'a PgRow, column: &str) -> &'a str {
    row.get(column).and_then(Value::as_str).unwrap_or_default()
}

/// The text of a column of the record `relation` names; "" when it has none.
fn related<'a>(row: &'a PgRow, relation: &str, column: &str) -> &'a str {
    row.get(relation)
        .and_then(Value::as_object)
        .map(|related| text(related, column))
        .unwrap_or_default()
}

fn is_set(row: &PgRow, column: &str) -> bool {
    row.get(column).and_then(Value::as_bool) == Some(true)
}

/// The texts of a list column.
fn listed(row: &PgRow, column: &str) -> Vec<String> {
    row.get(column)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

/// The argument `key` when it is one of `words`, in any case, as `words` writes it; none when
/// nothing is said.
fn one_of(
    args: &Map<String, Value>,
    key: &str,
    words: &[&'static str],
) -> Result<Option<&'static str>, DbError> {
    let Some(asked) = arg_string(args, key) else {
        return Ok(None);
    };
    words
        .iter()
        .copied()
        .find(|word| word.eq_ignore_ascii_case(asked))
        .map(Some)
        .ok_or_else(|| bad_data(format!("{key} must be one of: {}.", words.join(", "))))
}

/// The data store the argument `dataStoreId` names, if any.
fn store_asked(args: &Map<String, Value>) -> Result<Option<Uuid>, DbError> {
    id_asked(
        args,
        "dataStoreId",
        "dataStoreId must be a data store's ID: list stores with query_data_stores first.",
    )
}

/// The id the argument `key` gives, if any; `refusal` for what is none.
fn id_asked(args: &Map<String, Value>, key: &str, refusal: &str) -> Result<Option<Uuid>, DbError> {
    arg_string(args, key)
        .map(|id| parse_node_uuid(id).ok_or_else(|| bad_data(refusal)))
        .transpose()
}

/// Refuses a store that is not there, or that whoever asks may not open. One who reads no stores
/// at all is let on: what is asked about the store says itself what they may read.
async fn check_store(reads: Reads<'_>, id: Uuid) -> Result<(), DbError> {
    match readable(reads.record("DataStore", id, &columns(&["_id"])).await)? {
        Some(None) => Err(store_not_found()),
        Some(Some(_)) | None => Ok(()),
    }
}

fn store_not_found() -> DbError {
    bad_data("Data store not found, or you do not have access to it.")
}
