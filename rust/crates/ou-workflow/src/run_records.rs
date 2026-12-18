//! Running a workflow whose trigger acts on a record - On Create, On Update, On Create or Update
//! or On Delete of an incident, an alert, any model a workflow watches - with the record a
//! person names: by its number (`INC-8`, `#8`, `8`), by its name, or by its ID (#14675). A port
//! of Node's `Common/Types/Workflow/RunRecord.ts`, `Common/Utils/Project/RecordNumber.ts`,
//! `Common/Server/Utils/Workflow/RunRecordSearch.ts`, the What Happened rules of
//! `Common/Types/Workflow/CreateOrUpdateTrigger.ts` and
//! `App/FeatureSet/Workflow/Utils/RunRecordValues.ts` at `9d77202ce4e`.
//!
//! Every read is the person's own: their permissions decide what they find, so someone who may
//! not read incidents cannot look one up by its number. Every read is held to the workflow's
//! project, so another project's `INC-8` is never found. And none finds a private incident,
//! alert or episode, nor anything of one, which a workflow does not act on (#8914): the Run
//! Workflow panel never offers a record its run would stop on.
//!
//! The panel lists what a search finds ([`search_run_records`]); a run takes the one record a
//! reference names exactly, by its ID or its number ([`resolve_run_record_values`]): part of a
//! title is not enough to run with, and is refused with what to do instead.

use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::record_privacy::private_record_columns;
use ou_db_pg::{InteractionProps, ScopePredicate};
use ou_schema_ir::PgTableDescriptor;
use serde::Serialize;
use serde_json::{json, Map, Value};
use unicode_normalization::UnicodeNormalization;

use crate::api::record_trigger;
use crate::engine::WorkflowStore;
use crate::js::{is_js_whitespace, js_trim, json_stringify, number_to_string, utf16_prefix};
use crate::types::{WorkflowDefinition, WorkflowError};

/// The run argument a record trigger is started with (`RUN_RECORD_ARGUMENT_ID`).
pub const RUN_RECORD_ARGUMENT_ID: &str = "_id";

/// The value that says what started a run of On Create or Update (`WHAT_HAPPENED_ID`).
pub const WHAT_HAPPENED_ID: &str = "what-happened";

/// The most records one search lists (`RUN_RECORD_SEARCH_LIMIT`).
pub const RUN_RECORD_SEARCH_LIMIT: u32 = 10;

/// The longest search the server reads, in UTF-16 units; anything longer is refused
/// (`RUN_RECORD_SEARCH_MAX_LENGTH`).
pub const RUN_RECORD_SEARCH_MAX_LENGTH: usize = 200;

/// The most words of a name one search asks the database for (`RUN_RECORD_SEARCH_MAX_WORDS`).
pub const RUN_RECORD_SEARCH_MAX_WORDS: usize = 12;

/// The largest record number there can be: record numbers are PostgreSQL integers, and a number
/// past this one is an error in the query, not a record that does not exist
/// (`MAX_RUN_RECORD_NUMBER`).
pub const MAX_RUN_RECORD_NUMBER: u64 = 2_147_483_647;

/// The longest name the list shows; the rest is cut with an ellipsis
/// (`RUN_RECORD_NAME_MAX_LENGTH`).
pub const RUN_RECORD_NAME_MAX_LENGTH: usize = 120;

/// The most digits a record's number is read from (`TRAILING_NUMBER_PATTERN`'s `\d{1,15}`).
const TRAILING_NUMBER_MAX_DIGITS: usize = 15;

/// The columns that name a record, in the order a person would look for one
/// (`ModelExamples.DISPLAY_COLUMN_IDS`).
const DISPLAY_COLUMN_IDS: [&str; 4] = ["name", "title", "subject", "email"];

/// The column types a record's number is kept in (`NUMERIC_COLUMN_TYPES`), as the schema names
/// them: `TableColumnType`'s values.
const NUMERIC_COLUMN_TYPES: [&str; 6] = [
    "Number",
    "Small Number",
    "Big Number",
    "Positive Number",
    "Small Positive Number",
    "Big Positive Number",
];

/// The column types a record's number with its prefix is kept in (`TEXT_COLUMN_TYPES`):
/// `ShortText` and `LongText`.
const TEXT_COLUMN_TYPES: [&str; 2] = ["Text", "Long Text"];

/// The column types of a relation, which never name a record (`isRelationType`).
const RELATION_COLUMN_TYPES: [&str; 2] = ["Entity", "Entity Array"];

/// The suffix that names the column holding a record's number with its prefix
/// (`NUMBER_WITH_PREFIX_SUFFIX`).
const NUMBER_WITH_PREFIX_SUFFIX: &str = "WithPrefix";

/// What a record with only its bare number is shown with (`NumberPrefixUtil.DEFAULT_PREFIX`).
const DEFAULT_NUMBER_PREFIX: &str = "#";

/// The most of a refused What Happened a refusal quotes (`QUOTED_VALUE_MAX_LENGTH`).
const QUOTED_VALUE_MAX_LENGTH: usize = 40;

/// What a typed reference means (`RunRecordReference`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunRecordReference {
    /// Nothing typed: the newest records are listed.
    Empty,
    /// A record's ID, in lower case.
    Id(String),
    /// Ends in a number - `INC-8`, `#8`, `8` - and may be a record's number.
    Number {
        /// What was typed, trimmed, with wide digits and letters made plain.
        text: String,
        /// The number at the end.
        number: u64,
        /// What comes before it, as typed (`INC-`, `#`, ``).
        prefix: String,
    },
    /// Anything else: part of a title or a name.
    Text(String),
}

impl RunRecordReference {
    /// What was typed, trimmed and made plain (`reference.text`).
    pub fn text(&self) -> &str {
        match self {
            Self::Empty => "",
            Self::Id(id) => id,
            Self::Number { text, .. } | Self::Text(text) => text,
        }
    }
}

/// Whether `text` is a UUID, the shape every record ID has (`UUID_PATTERN`, case aside).
fn is_uuid_text(text: &str) -> bool {
    text.len() == 36
        && text.char_indices().all(|(index, c)| match index {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// `isRunRecordId`: whether a value is a record's ID as it is sent to a run - a UUID - which is
/// passed on as it always was.
pub fn is_run_record_id(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|text| is_uuid_text(js_trim(text)))
}

/// `parseRunRecordReference`: what a reference typed into Run Workflow means. NFKC turns a
/// full-width `ＩＮＣ－８` into `INC-8`, so it is read the same.
pub fn parse_run_record_reference(value: &str) -> RunRecordReference {
    let normalized: String = value.nfkc().collect();
    let text = js_trim(&normalized).to_string();
    if text.is_empty() {
        return RunRecordReference::Empty;
    }
    if is_uuid_text(&text) {
        return RunRecordReference::Id(text.to_lowercase());
    }
    // `/^([\s\S]*?)(\d{1,15})$/`: the shortest start that leaves at most fifteen digits, every
    // one of them a digit, to the end - so of a longer run of digits, the last fifteen.
    let trailing_digits = text.chars().rev().take_while(char::is_ascii_digit).count();
    if trailing_digits > 0 {
        let split = text.len() - trailing_digits.min(TRAILING_NUMBER_MAX_DIGITS);
        if let Ok(number) = text[split..].parse::<u64>() {
            if number <= MAX_RUN_RECORD_NUMBER {
                return RunRecordReference::Number {
                    prefix: text[..split].to_string(),
                    number,
                    text,
                };
            }
        }
    }
    RunRecordReference::Text(text)
}

/// `text` with every run of JavaScript whitespace (`\s+`) taken out.
fn without_whitespace(text: &str) -> String {
    text.chars().filter(|c| !is_js_whitespace(*c)).collect()
}

/// `text` with every run of JavaScript whitespace (`\s+`) made one space.
fn collapse_whitespace(text: &str) -> String {
    let mut collapsed = String::with_capacity(text.len());
    let mut in_whitespace = false;
    for c in text.chars() {
        if is_js_whitespace(c) {
            if !in_whitespace {
                collapsed.push(' ');
            }
            in_whitespace = true;
        } else {
            collapsed.push(c);
            in_whitespace = false;
        }
    }
    collapsed
}

/// `INC - 8` and `inc-8` are one reference (`normalizeReference`).
fn normalize_reference(text: &str) -> String {
    let normalized: String = text.nfkc().collect();
    without_whitespace(&normalized).to_lowercase()
}

/// `isRunRecordNumberMatch`: whether a record with the reference's number is the record meant.
/// A bare number (`8`, `#8`) names it whatever its prefix; a number with a prefix names it only
/// when that is the prefix it carries, so `ALT-8` typed for an incident is not `INC-8`. A record
/// keeps the prefix it was numbered with, so an incident numbered before the project's prefix
/// changed is named by its old one, as its page shows it.
pub fn is_run_record_number_match(
    reference: &RunRecordReference,
    number_with_prefix: Option<&str>,
) -> bool {
    let RunRecordReference::Number { text, prefix, .. } = reference else {
        return false;
    };
    let prefix = normalize_reference(prefix);
    if prefix.is_empty() || prefix == DEFAULT_NUMBER_PREFIX {
        return true;
    }
    number_with_prefix
        .filter(|stored| !stored.is_empty())
        .is_some_and(|stored| normalize_reference(stored) == normalize_reference(text))
}

/// Which columns number a model's records (`RecordNumberColumns`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordNumberColumns {
    /// The record's number: `incidentNumber`.
    pub number_column: &'static str,
    /// The number with the prefix it was given: `incidentNumberWithPrefix`.
    pub number_with_prefix_column: &'static str,
}

/// The type a column is declared with by `@TableColumn`, or none for a column the model does
/// not declare as one (`getTableColumns` leaves it out).
fn declared_type(table: &PgTableDescriptor, name: &str) -> Option<&'static str> {
    table
        .find_column(name)
        .and_then(|column| column.column_type)
}

/// `getRecordNumberColumns`: the first numeric column, in the order the model declares them,
/// with a `<column>WithPrefix` text column beside it - or none, for a model whose records have
/// no number.
pub fn record_number_columns(table: &PgTableDescriptor) -> Option<RecordNumberColumns> {
    table.field_order().iter().find_map(|name| {
        let column = table.find_column(name)?;
        if !column
            .column_type
            .is_some_and(|kind| NUMERIC_COLUMN_TYPES.contains(&kind))
        {
            return None;
        }
        let with_prefix =
            table.find_column(&format!("{}{NUMBER_WITH_PREFIX_SUFFIX}", column.name))?;
        with_prefix
            .column_type
            .is_some_and(|kind| TEXT_COLUMN_TYPES.contains(&kind))
            .then_some(RecordNumberColumns {
                number_column: column.name,
                number_with_prefix_column: with_prefix.name,
            })
    })
}

/// `getDisplayColumn`'s column, when the model names its records: the first of `name`, `title`,
/// `subject` and `email` it declares that is not a relation. None for a model whose records are
/// known by their ID alone.
pub fn record_name_column(table: &PgTableDescriptor) -> Option<&'static str> {
    DISPLAY_COLUMN_IDS.iter().find_map(|id| {
        declared_type(table, id)
            .filter(|kind| !RELATION_COLUMN_TYPES.contains(kind))
            .and_then(|_| table.find_column(id))
            .map(|column| column.name)
    })
}

/// Where a record of a model is looked up: its number and its name (`RunRecordColumns`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunRecordColumns {
    /// The columns that number its records, when it numbers them.
    pub number: Option<RecordNumberColumns>,
    /// The column that names a record - an incident's title - when it names them.
    pub name_column: Option<&'static str>,
}

/// `getRunRecordColumns`.
pub fn run_record_columns(table: &PgTableDescriptor) -> RunRecordColumns {
    RunRecordColumns {
        number: record_number_columns(table),
        name_column: record_name_column(table),
    }
}

/// `formatRecordNumber`: a record's number as every page shows it - `INC-8` as stored, else
/// `#8` for a record that has only the bare number - or none.
pub fn format_record_number(
    number: Option<&Value>,
    number_with_prefix: Option<&Value>,
) -> Option<String> {
    if let Some(stored) = number_with_prefix
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|stored| !stored.is_empty())
    {
        return Some(stored.to_string());
    }
    let number = number?.as_f64().filter(|number| number.is_finite())?;
    Some(format!(
        "{DEFAULT_NUMBER_PREFIX}{}",
        number_to_string(number)
    ))
}

/// `readRunRecordText`: a name as one line of text - a string, or a value the API sends as
/// `{ _type, value }` (a Name, an Email) - cut at [`RUN_RECORD_NAME_MAX_LENGTH`] characters,
/// counted so an emoji is never split. Anything else is no name.
pub fn read_run_record_text(value: Option<&Value>) -> Option<String> {
    let text = match value? {
        Value::String(text) => text.as_str(),
        Value::Object(object) => object.get("value").and_then(Value::as_str)?,
        _ => return None,
    };
    let text = collapse_whitespace(text);
    let text = js_trim(&text);
    if text.is_empty() {
        return None;
    }
    let characters: Vec<char> = text.chars().collect();
    if characters.len() <= RUN_RECORD_NAME_MAX_LENGTH {
        return Some(text.to_string());
    }
    let cut: String = characters[..RUN_RECORD_NAME_MAX_LENGTH - 1]
        .iter()
        .collect();
    Some(format!("{}…", cut.trim_end_matches(is_js_whitespace)))
}

/// `getRunRecordSearchWords`: the words of what was typed, of which a name must hold every one,
/// in any order - how a title half remembered is typed - and at most
/// [`RUN_RECORD_SEARCH_MAX_WORDS`] of them: the rest are left out rather than sent to the
/// database.
pub fn run_record_search_words(text: &str) -> Vec<String> {
    let normalized: String = text.nfkc().collect();
    normalized
        .split(is_js_whitespace)
        .filter(|word| !word.is_empty())
        .take(RUN_RECORD_SEARCH_MAX_WORDS)
        .map(ToString::to_string)
        .collect()
}

/// A model's name in the middle of a sentence (`nameInSentence`): a word that is simply
/// capitalized (`/^\p{Lu}\p{Ll}+$/u`) in lower case, any other as it is (`IoT Fleet` keeps
/// `IoT`).
fn name_in_sentence(name: &str) -> String {
    name.split(' ')
        .map(|word| {
            let mut chars = word.chars();
            let is_capitalized = chars.next().is_some_and(char::is_uppercase)
                && !chars.as_str().is_empty()
                && chars.all(char::is_lowercase);
            if is_capitalized {
                word.to_lowercase()
            } else {
                word.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// `RunRecordMessages.cannotRead`.
pub fn cannot_read_message(plural_name: &str) -> String {
    format!(
        "You don't have permission to read {}, so you can't look one up here.",
        name_in_sentence(plural_name)
    )
}

/// `RunRecordMessages.notARecordTrigger`.
pub const NOT_A_RECORD_TRIGGER_MESSAGE: &str =
    "This workflow's trigger doesn't run on a record, so there is nothing to look up.";

/// `RunRecordMessages.searchTooLong`.
pub const SEARCH_TOO_LONG_MESSAGE: &str = "Type at most 200 characters.";

/// `RunRecordMessages.noRecordWithNumber`.
pub fn no_record_with_number_message(singular_name: &str, text: &str) -> String {
    format!(
        "No {} in this project has the number {text}.",
        name_in_sentence(singular_name)
    )
}

/// `RunRecordMessages.pickFromList`.
pub fn pick_from_list_message(singular_name: &str) -> String {
    format!(
        "Pick the {} to run with from the list, or type its number or ID.",
        name_in_sentence(singular_name)
    )
}

/// The refusal of a lookup in a model without a project of its own (`RunRecordSearch.read`).
fn no_project_message(table: &PgTableDescriptor) -> String {
    let plural = if table.plural_name.is_empty() {
        "These records"
    } else {
        table.plural_name
    };
    format!("{plural} do not belong to a project, so the workflow can't be run with one.")
}

/// A model's records in a refusal: its plural name, else "these records".
fn records_named(table: &PgTableDescriptor) -> &'static str {
    if table.plural_name.is_empty() {
        "these records"
    } else {
        table.plural_name
    }
}

/// A refused value, as the refusal quotes it: one line, cut short (`quote`). Only the start is
/// ever quoted, however long the value is.
fn quote(value: &Value) -> String {
    let text = match value {
        Value::String(text) => text.clone(),
        other => json_stringify(other),
    };
    let start = collapse_whitespace(utf16_prefix(&text, QUOTED_VALUE_MAX_LENGTH * 4));
    let characters: Vec<char> = js_trim(&start).chars().collect();
    if characters.len() > QUOTED_VALUE_MAX_LENGTH {
        let cut: String = characters[..QUOTED_VALUE_MAX_LENGTH - 1].iter().collect();
        format!("{cut}…")
    } else {
        characters.into_iter().collect()
    }
}

/// `getWhatHappenedForRun`: what a run of On Create or Update is for - `created` when it says
/// nothing, as an empty choice is its first - or why it cannot be told
/// (`CreateOrUpdateTriggerMessages.notWhatHappened`).
pub fn what_happened_for_run(value: Option<&Value>) -> Result<&'static str, String> {
    match value {
        None | Some(Value::Null) => return Ok("created"),
        Some(Value::String(text)) if js_trim(text).is_empty() => return Ok("created"),
        _ => {}
    }
    // `readWhatHappened`: "created" or "updated", in any case and with space around it.
    match value
        .and_then(Value::as_str)
        .map(|text| js_trim(text).to_lowercase())
        .as_deref()
    {
        Some("created") => Ok("created"),
        Some("updated") => Ok("updated"),
        _ => Err(format!(
            "What Happened must be \"created\" or \"updated\", not \"{}\".",
            quote(value.unwrap_or(&Value::Null))
        )),
    }
}

/// How a record was found, which orders the list: exact matches first (`RunRecordMatch`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum RunRecordMatch {
    /// By its ID.
    Id,
    /// By its number.
    Number,
    /// By its name.
    Name,
    /// Nothing was typed: one of the newest records.
    Recent,
}

/// One record the Run Workflow panel lists (`RunRecordOption`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunRecordOption {
    /// Its ID.
    pub id: String,
    /// `INC-8`, when the model numbers its records.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number: Option<String>,
    /// `Database is down`, when the model names its records.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// When it was created, as an ISO date.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    /// How it was found.
    pub matched_by: RunRecordMatch,
}

/// One read of the records a run may name, as [`WorkflowStore::find_run_records`] makes it
/// (`RunRecordSearch.read`): `query` - the workflow's project's column included - with the
/// person's own permissions in that project, held to `narrowed_by`, newest first.
#[derive(Debug, Clone)]
pub struct RunRecordRead {
    /// The workflow's project, which the read is made in.
    pub project_id: String,
    /// The query.
    pub query: Map<String, Value>,
    /// The columns read.
    pub select: Map<String, Value>,
    /// The most rows read.
    pub limit: u32,
    /// What holds besides the query: no private record, nor anything of one.
    pub narrowed_by: Vec<ScopePredicate>,
}

/// `PrivateRecordReadFilter.keepToNotPrivate`: the rows of `table` that are no private record,
/// no part of one and name none - what a caller who is no person and sees no private record
/// reads. Nothing, for a model that has nothing to do with a private record.
fn not_private(table: &PgTableDescriptor) -> Vec<ScopePredicate> {
    // No person, no project: sees no private record.
    let nobody = InteractionProps::default();
    private_record_columns(table.table_name)
        .into_iter()
        .filter_map(|column| {
            let key = if column.is_record {
                "_id"
            } else {
                column.column
            };
            column.kind.names_filter(key, &nobody)
        })
        .collect()
}

/// A record's creation date as JavaScript's `toISOString` writes it, when it is one.
fn iso_date(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?;
    let at = DateTime::parse_from_rfc3339(text)
        .map(|at| at.with_timezone(&Utc))
        .or_else(|_| {
            chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f")
                .map(|at| at.and_utc())
        })
        .ok()?;
    Some(at.to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// `RunRecordSearch.toOption`: the record a row is, as the panel lists it.
fn to_option(
    row: &Map<String, Value>,
    columns: RunRecordColumns,
    matched_by: RunRecordMatch,
) -> Option<RunRecordOption> {
    let id = row
        .get("_id")
        .and_then(ou_db_pg::relation_id::read)
        .filter(|id| !id.is_empty())?;
    Some(RunRecordOption {
        id,
        number: columns.number.and_then(|number| {
            format_record_number(
                row.get(number.number_column),
                row.get(number.number_with_prefix_column),
            )
        }),
        name: columns
            .name_column
            .and_then(|name| read_run_record_text(row.get(name))),
        created_at: iso_date(row.get("createdAt")),
        matched_by,
    })
}

/// Who looks records up, and where.
struct Lookup<'a> {
    store: &'a dyn WorkflowStore,
    table: &'static PgTableDescriptor,
    project_id: &'a str,
    props: &'a InteractionProps,
    columns: RunRecordColumns,
}

impl Lookup<'_> {
    /// `RunRecordSearch.read`: the records `query` finds in the workflow's project, newest
    /// first, as the person may read them.
    async fn read(
        &self,
        mut query: Map<String, Value>,
        limit: u32,
        matched_by: RunRecordMatch,
    ) -> Result<Vec<RunRecordOption>, WorkflowError> {
        // A record is looked up in the workflow's project, so a model with no project of its
        // own has nothing to look up there.
        let Some(tenant_column) = self.table.tenant_column else {
            return Err(WorkflowError::BadData(no_project_message(self.table)));
        };
        query.insert(tenant_column.to_string(), json!(self.project_id));
        let mut select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("createdAt".to_string(), Value::Bool(true)),
        ]);
        if let Some(number) = self.columns.number {
            select.insert(number.number_column.to_string(), Value::Bool(true));
            select.insert(
                number.number_with_prefix_column.to_string(),
                Value::Bool(true),
            );
        }
        if let Some(name) = self.columns.name_column {
            select.insert(name.to_string(), Value::Bool(true));
        }
        let read = RunRecordRead {
            project_id: self.project_id.to_string(),
            query,
            select,
            limit,
            narrowed_by: not_private(self.table),
        };
        let rows = self
            .store
            .find_run_records(self.table, &read, self.props)
            .await?;
        Ok(rows
            .iter()
            .filter_map(|row| to_option(row, self.columns, matched_by))
            .collect())
    }

    /// `RunRecordSearch.findExact`: the one record a reference names exactly - by its ID, or by
    /// its number - or none. Part of a name never names a record exactly.
    async fn find_exact(
        &self,
        reference: &RunRecordReference,
    ) -> Result<Option<RunRecordOption>, WorkflowError> {
        match reference {
            RunRecordReference::Id(id) => {
                let query = Map::from_iter([("_id".to_string(), json!(id))]);
                Ok(self
                    .read(query, 1, RunRecordMatch::Id)
                    .await?
                    .into_iter()
                    .next())
            }
            RunRecordReference::Number { number, .. } => {
                let Some(columns) = self.columns.number else {
                    return Ok(None);
                };
                // Numbers are counted per project, so a project has one record with a number -
                // and a record keeps the prefix it was numbered with, which is what decides
                // whether "ALT-8" means this incident 8 (it does not).
                let query = Map::from_iter([(columns.number_column.to_string(), json!(number))]);
                let record = self
                    .read(query, 1, RunRecordMatch::Number)
                    .await?
                    .into_iter()
                    .next();
                Ok(record.filter(|record| {
                    is_run_record_number_match(reference, record.number.as_deref())
                }))
            }
            RunRecordReference::Empty | RunRecordReference::Text(_) => Ok(None),
        }
    }

    /// The records whose name holds every word of `text`, in any order, each word read as
    /// typed: a `%` or an `_` in it is that character (`QueryHelper.searchAllWords`).
    async fn by_name(
        &self,
        name_column: &str,
        text: &str,
        limit: u32,
    ) -> Result<Vec<RunRecordOption>, WorkflowError> {
        let words: Vec<String> = run_record_search_words(text)
            .into_iter()
            .map(|word| js_trim(&word).to_string())
            .filter(|word| !word.is_empty())
            .collect();
        // No words matches nothing: "every record" is never what an empty search meant.
        if words.is_empty() {
            return Ok(Vec::new());
        }
        // Every word in the name: none of the groups "the name does not hold this word" holds.
        let groups: Vec<Value> = words
            .iter()
            .map(|word| json!({ name_column: { "_type": "NotContains", "value": word } }))
            .collect();
        let query = Map::from_iter([(
            "filterGroups".to_string(),
            json!({ "_type": "FilterGroups", "match": "NoneOf", "groups": groups }),
        )]);
        self.read(query, limit, RunRecordMatch::Name).await
    }
}

/// `RunRecordSearch.search`: the records a search finds in `project_id`, read with `props` -
/// the person's own permissions - best first: the record with that ID or that number, then
/// those whose name holds every word typed, newest first; with nothing typed, the newest
/// records. Never a private incident, alert or episode, nor anything of one.
pub async fn search_run_records(
    store: &dyn WorkflowStore,
    table: &'static PgTableDescriptor,
    project_id: &str,
    props: &InteractionProps,
    search: &str,
) -> Result<Vec<RunRecordOption>, WorkflowError> {
    let lookup = Lookup {
        store,
        table,
        project_id,
        props,
        columns: run_record_columns(table),
    };
    let reference = parse_run_record_reference(search);
    let limit = RUN_RECORD_SEARCH_LIMIT;
    let mut found = Vec::new();
    if reference == RunRecordReference::Empty {
        found = lookup
            .read(Map::new(), limit, RunRecordMatch::Recent)
            .await?;
    }
    if matches!(
        reference,
        RunRecordReference::Id(_) | RunRecordReference::Number { .. }
    ) {
        found.extend(lookup.find_exact(&reference).await?);
    }
    // Part of a name - and a number too, which can be part of a title ("Error 500") as well as
    // a record's number.
    if let Some(name_column) = lookup.columns.name_column.filter(|_| {
        matches!(
            reference,
            RunRecordReference::Text(_) | RunRecordReference::Number { .. }
        )
    }) {
        found.extend(lookup.by_name(name_column, reference.text(), limit).await?);
    }
    let mut seen = std::collections::HashSet::new();
    Ok(found
        .into_iter()
        .filter(|option| seen.insert(option.id.clone()))
        .take(usize::try_from(limit).unwrap_or(usize::MAX))
        .collect())
}

/// `RunRecordSearch.resolve`: the one record `search` names exactly in `project_id`, by its ID
/// or its number, read with `props`; none for part of a name.
pub async fn resolve_run_record(
    store: &dyn WorkflowStore,
    table: &'static PgTableDescriptor,
    project_id: &str,
    props: &InteractionProps,
    search: &str,
) -> Result<Option<RunRecordOption>, WorkflowError> {
    let lookup = Lookup {
        store,
        table,
        project_id,
        props,
        columns: run_record_columns(table),
    };
    lookup.find_exact(&parse_run_record_reference(search)).await
}

/// A read refused for the permission to read the model's records, in words about the records
/// rather than the column the read was refused on (`searchAsCaller`, `resolveRunRecordValues`).
pub fn as_cannot_read(table: &PgTableDescriptor, error: WorkflowError) -> WorkflowError {
    match error {
        WorkflowError::NotAuthorized(_) => {
            WorkflowError::NotAuthorized(cannot_read_message(records_named(table)))
        }
        other => other,
    }
}

/// `resolveRunRecordValues`: the values Run Workflow starts a run of `workflow` with, with the
/// record a person named turned into its ID - looked up in `project_id` with `props`, the
/// person's own permissions, by its exact ID or number - and What Happened read as On Create or
/// Update reads it, anything but `created` or `updated` refused before the run is queued.
/// Values that name no record, or name one by its ID, go on as they came, as do those of a
/// trigger that does not run on a record.
pub async fn resolve_run_record_values(
    store: &dyn WorkflowStore,
    workflow: &WorkflowDefinition,
    project_id: &str,
    props: &InteractionProps,
    values: Value,
) -> Result<Value, WorkflowError> {
    let Value::Object(mut values) = values else {
        return Ok(values);
    };
    // Nothing named, or an ID: nothing to look up.
    let to_look_up = values
        .get(RUN_RECORD_ARGUMENT_ID)
        .filter(|value| !is_run_record_id(value))
        .and_then(Value::as_str)
        .filter(|text| !js_trim(text).is_empty())
        .map(ToString::to_string);
    // What Happened, which only On Create or Update reads.
    let asks_what_happened = values.contains_key(WHAT_HAPPENED_ID);
    if to_look_up.is_none() && !asks_what_happened {
        return Ok(Value::Object(values));
    }
    // Not a trigger that runs on a record: its values go on as they came.
    let Some((table, event)) = workflow.trigger_id.as_deref().and_then(record_trigger) else {
        return Ok(Value::Object(values));
    };
    if asks_what_happened && event == "on-create-or-update" {
        let what_happened =
            what_happened_for_run(values.get(WHAT_HAPPENED_ID)).map_err(WorkflowError::BadData)?;
        values.insert(WHAT_HAPPENED_ID.to_string(), json!(what_happened));
    }
    let Some(search) = to_look_up else {
        return Ok(Value::Object(values));
    };
    let reference = parse_run_record_reference(&search);
    let singular_name = if table.singular_name.is_empty() {
        "record"
    } else {
        table.singular_name
    };
    let record = resolve_run_record(store, table, project_id, props, &search)
        .await
        .map_err(|error| as_cannot_read(table, error))?;
    let Some(record) = record else {
        return Err(WorkflowError::BadData(match reference {
            RunRecordReference::Number { .. } => {
                no_record_with_number_message(singular_name, reference.text())
            }
            _ => pick_from_list_message(singular_name),
        }));
    };
    values.insert(RUN_RECORD_ARGUMENT_ID.to_string(), json!(record.id));
    Ok(Value::Object(values))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn number(text: &str, number: u64, prefix: &str) -> RunRecordReference {
        RunRecordReference::Number {
            text: text.to_string(),
            number,
            prefix: prefix.to_string(),
        }
    }

    #[test]
    fn a_reference_is_read_as_node_reads_it() {
        assert_eq!(parse_run_record_reference("  "), RunRecordReference::Empty);
        assert_eq!(
            parse_run_record_reference(" 550E8400-E29B-41D4-A716-446655440000 "),
            RunRecordReference::Id("550e8400-e29b-41d4-a716-446655440000".to_string())
        );
        assert_eq!(
            parse_run_record_reference("ＩＮＣ－８"),
            number("INC-8", 8, "INC-")
        );
        assert_eq!(parse_run_record_reference("#12"), number("#12", 12, "#"));
        assert_eq!(parse_run_record_reference("8"), number("8", 8, ""));
        assert_eq!(
            parse_run_record_reference("Error 500"),
            number("Error 500", 500, "Error ")
        );
        // Past what a record number can be: text.
        assert_eq!(
            parse_run_record_reference("INC-2147483648"),
            RunRecordReference::Text("INC-2147483648".to_string())
        );
        // Of more than fifteen digits, the last fifteen are the number: past the largest.
        assert_eq!(
            parse_run_record_reference("1234567890123456"),
            RunRecordReference::Text("1234567890123456".to_string())
        );
        // ... and a small one when the digits before them are zeros.
        assert_eq!(
            parse_run_record_reference("A00000000000000008"),
            number("A00000000000000008", 8, "A00")
        );
        assert_eq!(
            parse_run_record_reference("Database is down"),
            RunRecordReference::Text("Database is down".to_string())
        );
    }

    #[test]
    fn an_id_goes_on_as_it_came() {
        assert!(is_run_record_id(&json!(
            " 550e8400-e29b-41d4-a716-446655440000\u{feff}"
        )));
        assert!(!is_run_record_id(&json!("INC-8")));
        assert!(!is_run_record_id(&json!(8)));
        assert!(!is_run_record_id(&json!(
            "550e8400-e29b-41d4-a716-44665544000g"
        )));
    }

    #[test]
    fn a_number_names_the_record_whose_prefix_it_carries() {
        let reference = |text: &str| parse_run_record_reference(text);
        assert!(is_run_record_number_match(&reference("8"), Some("INC-8")));
        assert!(is_run_record_number_match(&reference("#8"), Some("INC-8")));
        assert!(is_run_record_number_match(&reference("# 8"), Some("INC-8")));
        assert!(is_run_record_number_match(
            &reference("inc - 8"),
            Some("INC-8")
        ));
        assert!(!is_run_record_number_match(
            &reference("ALT-8"),
            Some("INC-8")
        ));
        assert!(!is_run_record_number_match(&reference("INC-8"), None));
        assert!(!is_run_record_number_match(&reference("INC-8"), Some("")));
        assert!(!is_run_record_number_match(
            &reference("down"),
            Some("INC-8")
        ));
    }

    #[test]
    fn what_happened_is_read_as_the_trigger_reads_it() -> TestResult {
        assert_eq!(what_happened_for_run(None), Ok("created"));
        assert_eq!(what_happened_for_run(Some(&json!(null))), Ok("created"));
        assert_eq!(what_happened_for_run(Some(&json!("  "))), Ok("created"));
        assert_eq!(
            what_happened_for_run(Some(&json!(" Updated "))),
            Ok("updated")
        );
        assert_eq!(
            what_happened_for_run(Some(&json!("deleted"))),
            Err("What Happened must be \"created\" or \"updated\", not \"deleted\".".to_string())
        );
        assert_eq!(
            what_happened_for_run(Some(&json!(5))),
            Err("What Happened must be \"created\" or \"updated\", not \"5\".".to_string())
        );
        assert_eq!(
            what_happened_for_run(Some(&json!({ "a": [1, 2] }))),
            Err(
                "What Happened must be \"created\" or \"updated\", not \"{\"a\":[1,2]}\"."
                    .to_string()
            )
        );
        // Quoted as one line, cut at forty characters.
        let long = format!("de\nleted {}", "x".repeat(60));
        let refusal = what_happened_for_run(Some(&json!(long)))
            .err()
            .ok_or("a long value is refused")?;
        assert_eq!(
            refusal,
            format!(
                "What Happened must be \"created\" or \"updated\", not \"de leted {}…\".",
                "x".repeat(30)
            )
        );
        Ok(())
    }

    #[test]
    fn the_messages_name_the_model_in_a_sentence() {
        assert_eq!(
            no_record_with_number_message("Incident", "INC-8"),
            "No incident in this project has the number INC-8."
        );
        assert_eq!(
            pick_from_list_message("Scheduled Maintenance Event"),
            "Pick the scheduled maintenance event to run with from the list, or type its number or ID."
        );
        assert_eq!(
            cannot_read_message("IoT Fleets"),
            "You don't have permission to read IoT fleets, so you can't look one up here."
        );
        assert_eq!(
            cannot_read_message("A"),
            "You don't have permission to read A, so you can't look one up here."
        );
    }

    #[test]
    fn incidents_are_numbered_and_named_by_their_columns() -> TestResult {
        let incident = ou_db_pg::find_table("Incident").ok_or("the schema has incidents")?;
        assert_eq!(
            run_record_columns(incident),
            RunRecordColumns {
                number: Some(RecordNumberColumns {
                    number_column: "incidentNumber",
                    number_with_prefix_column: "incidentNumberWithPrefix",
                }),
                name_column: Some("title"),
            }
        );
        let monitor = ou_db_pg::find_table("Monitor").ok_or("the schema has monitors")?;
        assert_eq!(
            run_record_columns(monitor),
            RunRecordColumns {
                number: None,
                name_column: Some("name"),
            }
        );
        assert_eq!(
            format_record_number(Some(&json!(8)), Some(&json!(" INC-8 "))),
            Some("INC-8".to_string())
        );
        assert_eq!(
            format_record_number(Some(&json!(8)), Some(&json!(" "))),
            Some("#8".to_string())
        );
        assert_eq!(format_record_number(Some(&json!("8")), None), None);
        assert_eq!(format_record_number(None, None), None);
        Ok(())
    }

    #[test]
    fn a_name_is_one_line_cut_short() {
        assert_eq!(
            read_run_record_text(Some(&json!("  Database\n is   down "))),
            Some("Database is down".to_string())
        );
        assert_eq!(
            read_run_record_text(Some(&json!({ "_type": "Name", "value": "Ops" }))),
            Some("Ops".to_string())
        );
        assert_eq!(read_run_record_text(Some(&json!(" "))), None);
        assert_eq!(read_run_record_text(Some(&json!(42))), None);
        let long = format!("{} {}", "a".repeat(118), "b".repeat(10));
        assert_eq!(
            read_run_record_text(Some(&json!(long))),
            Some(format!("{}…", "a".repeat(118)))
        );
        let emoji = "😀".repeat(130);
        assert_eq!(
            read_run_record_text(Some(&json!(emoji))),
            Some(format!("{}…", "😀".repeat(119)))
        );
    }

    #[test]
    fn a_search_is_read_word_by_word() {
        assert_eq!(
            run_record_search_words(" database\u{3000}down "),
            vec!["database".to_string(), "down".to_string()]
        );
        let many: Vec<String> = (0..20).map(|n| format!("w{n}")).collect();
        assert_eq!(
            run_record_search_words(&many.join(" ")).len(),
            RUN_RECORD_SEARCH_MAX_WORDS
        );
    }

    #[test]
    fn an_option_is_what_the_panel_reads() -> TestResult {
        let row = Map::from_iter([
            (
                "_id".to_string(),
                json!("0f8fad5b-d9cb-469f-a165-70867728950e"),
            ),
            (
                "createdAt".to_string(),
                json!("2026-12-18T17:20:01.123456+00:00"),
            ),
            ("incidentNumber".to_string(), json!(8)),
            ("incidentNumberWithPrefix".to_string(), json!("INC-8")),
            ("title".to_string(), json!("Database is down")),
        ]);
        let incident = ou_db_pg::find_table("Incident").ok_or("the schema has incidents")?;
        let option = to_option(&row, run_record_columns(incident), RunRecordMatch::Number);
        assert_eq!(
            serde_json::to_value(option).ok(),
            Some(json!({
                "id": "0f8fad5b-d9cb-469f-a165-70867728950e",
                "number": "INC-8",
                "name": "Database is down",
                "createdAt": "2026-12-18T17:20:01.123Z",
                "matchedBy": "Number",
            }))
        );
        let bare = Map::from_iter([(
            "_id".to_string(),
            json!("0f8fad5b-d9cb-469f-a165-70867728950e"),
        )]);
        assert_eq!(
            serde_json::to_value(to_option(
                &bare,
                run_record_columns(incident),
                RunRecordMatch::Recent
            ))
            .ok(),
            Some(json!({ "id": "0f8fad5b-d9cb-469f-a165-70867728950e", "matchedBy": "Recent" }))
        );
        Ok(())
    }

    #[test]
    fn a_private_record_and_its_parts_are_never_read() {
        let table = |name: &str| ou_db_pg::find_table(name);
        assert_eq!(table("Incident").map(|t| not_private(t).len()), Some(1));
        assert_eq!(
            table("IncidentInternalNote").map(|t| not_private(t).is_empty()),
            Some(false)
        );
        assert_eq!(table("Monitor").map(|t| not_private(t).len()), Some(0));
    }
}
