//! The tables a Power Query (M) expression reads (Node's `Bi/PowerQuery.ts`, at `9d77202ce4e`).
//!
//! Each table of a Power BI dataset has a Power Query expression, which Power BI's workspace scan
//! returns. What it reads is said in a few ways, all read here:
//!
//! - A connector call names the server and, for most, the database: `Sql.Database("sql01",
//!   "Sales")`, `PostgreSQL.Database("pg:5432", "shop")`, `Snowflake.Databases(account,
//!   warehouse)`, `GoogleBigQuery.Database()`, `Databricks.Catalogs(host, path)`...
//! - Navigation steps then pick the table: `Source{[Schema="dbo",Item="Orders"]}[Data]`; or
//!   `[Name="ORDERS",Kind="Table"]` after its database and schema steps; or, for Redshift and
//!   BigQuery's project, a Name with no Kind, which is the next level down.
//! - Or SQL does: a connector call's `Query` option, `Value.NativeQuery(source, "SELECT ...")`,
//!   or `Odbc.Query`.
//!
//! Dataverse is read through its SQL connector (`CommonDataService.Database`) and its OData ones
//! (`Cds.Entities`, `Dataverse.Contents`), whose tables are entity sets at the environment URL's
//! host. A dataset's shared expressions are read too: a parameter's value stands wherever it is
//! named, and a shared query a table reads from is read as part of the table. A dataflow is read
//! to its entity (`PowerPlatform.Dataflows`, then the workspace, the dataflow and the entity), whose
//! own tables are the dataflow's query of that name.
//!
//! The expression is read as a stream of M tokens, not evaluated, and as JavaScript reads it: its
//! lengths in UTF-16 units, a character outside the Basic Multilingual Plane two of them. Two
//! ways differ from Node's, both past any real expression: half a character escaped in a string
//! (`"#(D83D)"`) is U+FFFD, as a Rust string holds no half alone, so halves in two strings joined
//! with `&` are not joined into their character; and a read stops following sources and shared
//! queries inside each other [`MAX_READ_DEPTH`] deep, where Node follows them until its stack
//! runs out.

use crate::data_observability::bi::tables::{
    read_sql_tables, BiTableDefaults, BiTableRef, MAX_BI_NAME_LENGTH,
};
use crate::data_observability::js::{clamp_utf16, is_js_white_space, js_trim};
use std::collections::{HashMap, HashSet};

#[cfg(test)]
mod tests;

/// The longest expression read, in UTF-16 units.
const MAX_EXPRESSION_LENGTH: usize = 200_000;
/// The most tokens read of one expression.
const MAX_TOKENS: usize = 50_000;
/// How many shared queries deep a dataset's table reads are followed.
const MAX_REFERENCE_DEPTH: usize = 10;
/// The most members read of a section document.
const MAX_SECTION_MEMBERS: usize = 2_000;
/// The longest section document read, in UTF-16 units.
const MAX_SECTION_LENGTH: usize = 5_000_000;
/// The longest name read as one token (and section member name), in UTF-16 units.
const NAME_WINDOW: usize = 500;
/// The longest number read as one token, in UTF-16 units.
const NUMBER_WINDOW: usize = 100;
/// How deep one read follows shared queries named as values, and `Value.NativeQuery` sources,
/// inside each other. Node follows them until its stack runs out, which throws; a Rust thread
/// whose stack runs out aborts the process, so a read stops here, far deeper than any real
/// expression goes.
const MAX_READ_DEPTH: usize = 100;

/// A connector OneUptime reads a database's tables through (`PowerQueryConnector`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Connector {
    /// As [`BiTableRef`] names the engine.
    engine: &'static str,
    /// The argument naming the server.
    host_argument: Option<usize>,
    /// The argument naming the database.
    database_argument: Option<usize>,
    /// Navigation starts above schemas: a Name with no Kind is a database first.
    navigates_databases: bool,
    /// The database Power Query navigates is one OneUptime names (Athena's data catalog is not).
    keeps_database: bool,
    /// Dataverse's OData connectors: the host argument is the environment's URL, and a table is
    /// picked by its entity set (`{[EntitySetName="accounts"]}`) after a group step.
    reads_entity_sets: bool,
}

/// A connector of `engine`, its server the first argument (`connector`).
const fn connector(engine: &'static str) -> Connector {
    Connector {
        engine,
        host_argument: Some(0),
        database_argument: None,
        navigates_databases: false,
        keeps_database: true,
        reads_entity_sets: false,
    }
}

/// Each connector by its function's name, in lower case (`CONNECTORS`).
const CONNECTORS: &[(&str, Connector)] = &[
    (
        "sql.database",
        Connector {
            database_argument: Some(1),
            ..connector("sqlserver")
        },
    ),
    (
        "sql.databases",
        Connector {
            navigates_databases: true,
            ..connector("sqlserver")
        },
    ),
    (
        "postgresql.database",
        Connector {
            database_argument: Some(1),
            ..connector("postgresql")
        },
    ),
    (
        "mysql.database",
        Connector {
            database_argument: Some(1),
            ..connector("mysql")
        },
    ),
    ("oracle.database", connector("oracle")),
    (
        "amazonredshift.database",
        Connector {
            database_argument: Some(1),
            ..connector("redshift")
        },
    ),
    (
        "snowflake.databases",
        Connector {
            navigates_databases: true,
            ..connector("snowflake")
        },
    ),
    (
        "googlebigquery.database",
        Connector {
            host_argument: None,
            navigates_databases: true,
            ..connector("bigquery")
        },
    ),
    (
        "googlebigqueryaad.database",
        Connector {
            host_argument: None,
            navigates_databases: true,
            ..connector("bigquery")
        },
    ),
    (
        "databricks.catalogs",
        Connector {
            navigates_databases: true,
            ..connector("databricks")
        },
    ),
    (
        "databricks.contents",
        Connector {
            navigates_databases: true,
            ..connector("databricks")
        },
    ),
    (
        "databricksmulticloud.catalogs",
        Connector {
            navigates_databases: true,
            ..connector("databricks")
        },
    ),
    (
        "amazonathena.databases",
        Connector {
            navigates_databases: true,
            keeps_database: false,
            ..connector("athena")
        },
    ),
    ("commondataservice.database", connector("dataverse")),
    // Dataverse's OData connectors: Common Data Service (Legacy), and Dataverse.Contents.
    (
        "cds.entities",
        Connector {
            reads_entity_sets: true,
            ..connector("dataverse")
        },
    ),
    (
        "cds.contents",
        Connector {
            reads_entity_sets: true,
            ..connector("dataverse")
        },
    ),
    (
        "dataverse.contents",
        Connector {
            reads_entity_sets: true,
            ..connector("dataverse")
        },
    ),
    ("teradata.database", connector("teradata")),
    (
        "db2.database",
        Connector {
            database_argument: Some(1),
            ..connector("db2")
        },
    ),
    (
        "sybase.database",
        Connector {
            database_argument: Some(1),
            ..connector("sybase")
        },
    ),
    ("saphana.database", connector("saphana")),
    (
        "informix.database",
        Connector {
            database_argument: Some(1),
            ..connector("informix")
        },
    ),
    (
        "vertica.database",
        Connector {
            database_argument: Some(1),
            ..connector("vertica")
        },
    ),
    (
        "impala.database",
        Connector {
            navigates_databases: true,
            ..connector("impala")
        },
    ),
];

fn connector_named(name: &str) -> Option<Connector> {
    CONNECTORS
        .iter()
        .find(|(known, _)| *known == name)
        .map(|(_, found)| *found)
}

/// What a dataflow connector's navigation is read with: no engine OneUptime watches, no host
/// (`DATAFLOWS`).
const DATAFLOWS: Connector = Connector {
    host_argument: None,
    ..connector("dataflows")
};

/// SQL handed to a source: `Value.NativeQuery(source, sql)` (`NATIVE_QUERY`), and
/// `Odbc.Query(dsn, sql)` and its like (`SQL_QUERIES`).
const NATIVE_QUERY: &str = "value.nativequery";
const SQL_QUERIES: [&str; 3] = ["odbc.query", "oledb.query", "adodotnet.query"];

/// Power BI's dataflow connectors: navigation after them picks a workspace, a dataflow and an
/// entity (`DATAFLOW_CONNECTORS`).
const DATAFLOW_CONNECTORS: [&str; 2] = ["powerplatform.dataflows", "powerbi.dataflows"];

/// The libraries whose data is no database's table: navigation after them reads a sheet, a file
/// or a folder, never a table OneUptime could watch (`NOT_A_DATABASE`).
const NOT_A_DATABASE: &[&str] = &[
    "excel",
    "csv",
    "web",
    "sharepoint",
    "folder",
    "file",
    "json",
    "xml",
    "odata",
    "text",
    "lines",
    "binary",
    "pdf",
    "access",
    "azurestorage",
    "azuredatalake",
    "azureblobs",
    "hdfs",
    "parquet",
    "powerplatform",
    "powerbi",
    "analysisservices",
    "salesforce",
    "exchange",
    "activedirectory",
    "lakehouse",
    "warehouse",
    "fabric",
    "kusto",
    "azuredataexplorer",
    "cds",
    "dataverse",
    "dynamics",
    "odbc",
    "oledb",
    "adodotnet",
    "googleanalytics",
    "googlesheets",
    "smartsheet",
    "quickbooks",
    "zendesk",
    "github",
    "sharepointlist",
];

/// Whether a function, by its name in lower case, reads no database: `/^(excel|csv|...)\./i`.
/// None of the libraries holds a dot, so it is the name's part before its first.
fn is_not_a_database(name: &str) -> bool {
    name.split_once('.')
        .is_some_and(|(library, _)| NOT_A_DATABASE.contains(&library))
}

/// The kinds of navigation step that pick a table (`TABLE_KINDS`).
const TABLE_KINDS: [&str; 3] = ["table", "view", "materializedview"];

/// M's keywords: names nothing defines (`KEYWORDS`).
const KEYWORDS: [&str; 21] = [
    "and",
    "as",
    "each",
    "else",
    "error",
    "false",
    "if",
    "in",
    "is",
    "let",
    "meta",
    "not",
    "null",
    "or",
    "otherwise",
    "section",
    "shared",
    "then",
    "true",
    "try",
    "type",
];

/// The punctuation read as one token of two characters (`TWO_CHARACTER_PUNCTUATION`).
const TWO_CHARACTER_PUNCTUATION: [&str; 6] = ["=>", "<=", ">=", "<>", "..", "??"];

/// Whether `text` starts with a URL's scheme: `/^[a-z][a-z0-9+.-]*:\/\//i` (`URL_SCHEME`), whose
/// case folding is ASCII's.
fn has_url_scheme(text: &str) -> bool {
    if !text.bytes().next().is_some_and(|b| b.is_ascii_alphabetic()) {
        return false;
    }
    let rest = text.get(1..).unwrap_or_default();
    let scheme = rest
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'))
        .count();
    rest.get(scheme..)
        .is_some_and(|rest| rest.starts_with("://"))
}

/// An environment's URL as its host (`hostOfUrl`): `https://org.crm.dynamics.com/` is
/// `org.crm.dynamics.com`, and so is `org.crm.dynamics.com`, read as an `https` URL. None for
/// what is no URL, or one with no host.
pub fn host_of_url(value: Option<&str>) -> Option<String> {
    let text = js_trim(value.unwrap_or_default());
    if text.is_empty() {
        return None;
    }
    let url = if has_url_scheme(text) {
        url::Url::parse(text)
    } else {
        url::Url::parse(&format!("https://{text}"))
    };
    url.ok()?
        .host_str()
        .filter(|host| !host.is_empty())
        .map(str::to_string)
}

/// What a dataset's expression might name: its parameters and its shared queries
/// (`PowerQueryContext`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PowerQueryContext {
    /// Each parameter's value by its name, in the order they were set, each name once as in a
    /// `Map` ([`PowerQueryContext::set_parameter`]). A name is looked up as written, then in any
    /// case, the first set first.
    pub parameters: Vec<(String, String)>,
    /// Each shared query by its name: a step that names one starts where its navigation ends.
    pub queries: HashMap<String, String>,
}

impl PowerQueryContext {
    /// A parameter's value, set as a `Map` sets it: a name set again keeps its place.
    pub fn set_parameter(&mut self, name: &str, value: String) {
        match self.parameters.iter_mut().find(|(known, _)| known == name) {
            Some((_, known)) => *known = value,
            None => self.parameters.push((name.to_string(), value)),
        }
    }
}

/// A database a connector call names (`PowerQuerySource`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PowerQuerySource {
    /// The engine, as [`BiTableRef`] names it.
    pub engine: String,
    /// Its server.
    pub host: Option<String>,
    /// Its database.
    pub database: Option<String>,
}

/// A dataflow's entity a query reads (`PowerQueryDataflowEntity`): `PowerPlatform.Dataflows`,
/// then the workspace, the dataflow and the entity, each by id or by name. Its own tables are the
/// dataflow's query of that name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PowerQueryDataflowEntity {
    /// The workspace's id, in lower case.
    pub workspace_id: Option<String>,
    /// The workspace's name.
    pub workspace_name: Option<String>,
    /// The dataflow's id, in lower case.
    pub dataflow_id: Option<String>,
    /// The dataflow's name.
    pub dataflow_name: Option<String>,
    /// The entity.
    pub entity: String,
}

/// What an expression, or a dataset, reads (`PowerQueryRead`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PowerQueryRead {
    /// The tables it reads.
    pub tables: Vec<BiTableRef>,
    /// Each database a connector call names, once in each expression read.
    pub sources: Vec<PowerQuerySource>,
    /// Each dataflow entity it reads, once.
    pub dataflow_entities: Vec<PowerQueryDataflowEntity>,
}

/// A dataset's tables and shared expressions, as Power BI's scan returns them
/// (`PowerQueryDataset`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PowerQueryDataset {
    /// Each table's source expressions.
    pub tables: Vec<PowerQueryTable>,
    /// The dataset's shared expressions: parameters, and queries the tables read from.
    pub expressions: Vec<PowerQueryExpression>,
}

/// A dataset's table, with its source expressions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PowerQueryTable {
    /// Its name.
    pub name: String,
    /// Its source expressions.
    pub sources: Vec<String>,
}

/// A named expression: a dataset's shared expression, or a section document's member.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PowerQueryExpression {
    /// Its name.
    pub name: String,
    /// Its expression.
    pub expression: String,
}

/// `<workspaceId>\0<workspaceName>\0<dataflowId>\0<dataflowName>\0<entity>`, in lower case
/// (`getPowerQueryDataflowEntityKey`).
pub fn get_power_query_dataflow_entity_key(entity: &PowerQueryDataflowEntity) -> String {
    [
        entity.workspace_id.as_deref(),
        entity.workspace_name.as_deref(),
        entity.dataflow_id.as_deref(),
        entity.dataflow_name.as_deref(),
        Some(entity.entity.as_str()),
    ]
    .map(|part| part.unwrap_or_default().to_lowercase())
    .join("\u{0}")
}

/// Each dataflow entity once, the first kept (`uniqueDataflowEntities`).
pub fn unique_dataflow_entities(
    entities: Vec<PowerQueryDataflowEntity>,
) -> Vec<PowerQueryDataflowEntity> {
    let mut seen = HashSet::new();
    entities
        .into_iter()
        .filter(|entity| seen.insert(get_power_query_dataflow_entity_key(entity)))
        .collect()
}

/// What an M token is (`TokenKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenKind {
    /// A string literal.
    String,
    /// A name: a step, a function (`Sql.Database`), a keyword, or a name in quotes.
    Name,
    /// Punctuation: one character, or one of `=>`, `<=`, `>=`, `<>`, `..` and `??`.
    Punct,
    /// A number.
    Number,
}

/// One M token (`Token`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    /// What it is.
    pub kind: TokenKind,
    /// Its text: a string's with its escapes decoded, a quoted name's without its quotes.
    pub value: String,
    /// A name written in quotes (`#"Changed Type"`): never a keyword.
    pub is_quoted: bool,
}

impl Token {
    fn new(kind: TokenKind, value: impl Into<String>) -> Self {
        Self {
            kind,
            value: value.into(),
            is_quoted: false,
        }
    }
}

/// The byte of `bytes` at `position`, where that is before `limit`.
fn byte_before(bytes: &[u8], position: usize, limit: usize) -> Option<u8> {
    if position < limit {
        bytes.get(position).copied()
    } else {
        None
    }
}

fn is_name_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn is_name_part(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// The length of the name at `index`, dotted ones (`Sql.Database`) and `#date`, `#table`...
/// included: `/^#?[A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_]*)*/` within the next 500
/// units. A name is ASCII, so its units are its bytes.
fn name_length(bytes: &[u8], index: usize) -> Option<usize> {
    let limit = index.saturating_add(NAME_WINDOW);
    let at = |position: usize| byte_before(bytes, position, limit);
    let mut position = index;
    if at(position) == Some(b'#') {
        position += 1;
    }
    if !at(position).is_some_and(is_name_start) {
        return None;
    }
    position += 1;
    while at(position).is_some_and(is_name_part) {
        position += 1;
    }
    while at(position) == Some(b'.') && at(position + 1).is_some_and(is_name_start) {
        position += 2;
        while at(position).is_some_and(is_name_part) {
            position += 1;
        }
    }
    Some(position - index)
}

/// The length of the number at `index`: `/^(?:0x[0-9a-fA-F]+|\d+(?:\.\d+)?(?:[eE][+-]?\d+)?)/`
/// within the next 100 units.
fn number_length(bytes: &[u8], index: usize) -> Option<usize> {
    let limit = index.saturating_add(NUMBER_WINDOW);
    let at = |position: usize| byte_before(bytes, position, limit);
    let digits_from = |mut position: usize| {
        while at(position).is_some_and(|b| b.is_ascii_digit()) {
            position += 1;
        }
        position
    };
    if at(index) == Some(b'0')
        && at(index + 1) == Some(b'x')
        && at(index + 2).is_some_and(|b| b.is_ascii_hexdigit())
    {
        let mut position = index + 3;
        while at(position).is_some_and(|b| b.is_ascii_hexdigit()) {
            position += 1;
        }
        return Some(position - index);
    }
    if !at(index).is_some_and(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut position = digits_from(index + 1);
    if at(position) == Some(b'.') && at(position + 1).is_some_and(|b| b.is_ascii_digit()) {
        position = digits_from(position + 2);
    }
    if at(position).is_some_and(|b| b == b'e' || b == b'E') {
        let mut exponent = position + 1;
        if at(exponent).is_some_and(|b| b == b'+' || b == b'-') {
            exponent += 1;
        }
        if at(exponent).is_some_and(|b| b.is_ascii_digit()) {
            position = digits_from(exponent + 1);
        }
    }
    Some(position - index)
}

/// A code point as `String.fromCodePoint` writes it, in UTF-16 units: a surrogate's code alone.
fn push_code_point(units: &mut Vec<u16>, point: u32) {
    match char::from_u32(point) {
        Some(c) => {
            let mut buffer = [0; 2];
            units.extend_from_slice(c.encode_utf16(&mut buffer));
        }
        None => units.extend(u16::try_from(point).ok()),
    }
}

/// An escape's body, in UTF-16 units: `#(cr)`, `#(lf)`, `#(tab)`, `#(#)`, `#(000D)` and lists of
/// them, `#(cr,lf)` (`decodeEscape`). None when any part is no escape: each part, trimmed and in
/// lower case, is at most eight ASCII characters, so the reading stops at the first longer one.
fn decode_escape(body: &str) -> Option<Vec<u16>> {
    let mut units = Vec::new();
    let mut chars = body.chars();
    loop {
        let mut code = String::new();
        let mut after_code = false;
        let ended = loop {
            match chars.next() {
                None => break true,
                Some(',') => break false,
                Some(c) if is_js_white_space(c) => after_code = !code.is_empty(),
                Some(c) => {
                    if after_code || code.len() >= 8 || !c.is_ascii() {
                        return None;
                    }
                    code.push(c.to_ascii_lowercase());
                }
            }
        };
        match code.as_str() {
            "cr" => units.push(0x0D),
            "lf" => units.push(0x0A),
            "tab" => units.push(0x09),
            "#" => units.push(0x23),
            _ if matches!(code.len(), 4 | 8)
                && code.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) =>
            {
                let point = u32::from_str_radix(&code, 16).ok()?;
                if point > 0x10_FFFF {
                    return None;
                }
                push_code_point(&mut units, point);
            }
            _ => return None,
        }
        if ended {
            return Some(units);
        }
    }
}

/// A string literal from its opening quote at `start`: its text, and where it ends
/// (`readStringLiteral`). Its text is built in UTF-16 units, as JavaScript builds it, so escaped
/// halves of a surrogate pair make their character; a half alone is written as U+FFFD.
fn read_string_literal(source: &str, start: usize) -> (String, usize) {
    let bytes = source.as_bytes();
    let mut units: Vec<u16> = Vec::new();
    let mut index = start + 1;
    // The first `)` at or after where it was last looked for: the search only moves on.
    let mut closing: Option<Option<usize>> = None;
    while index < source.len() {
        let Some(c) = source.get(index..).and_then(|rest| rest.chars().next()) else {
            break;
        };
        if c == '"' {
            if bytes.get(index + 1) == Some(&b'"') {
                units.push(0x22);
                index += 2;
                continue;
            }
            return (String::from_utf16_lossy(&units), index + 1);
        }
        if c == '#' && bytes.get(index + 1) == Some(&b'(') {
            let from = index + 2;
            let close = match closing {
                Some(found) if found.is_none_or(|close| close >= from) => found,
                _ => {
                    let found = source
                        .get(from..)
                        .and_then(|rest| rest.find(')'))
                        .map(|at| from + at);
                    closing = Some(found);
                    found
                }
            };
            let decoded = close.and_then(|close| {
                source
                    .get(from..close)
                    .and_then(decode_escape)
                    .map(|decoded| (decoded, close))
            });
            if let Some((decoded, close)) = decoded {
                units.extend(decoded);
                index = close + 1;
                continue;
            }
        }
        let mut buffer = [0; 2];
        units.extend_from_slice(c.encode_utf16(&mut buffer));
        index += c.len_utf8();
    }
    (String::from_utf16_lossy(&units), index)
}

/// The expression as M tokens, comments and white space left out (`tokenizePowerQuery`): its
/// first 200,000 UTF-16 units, and at most 50,000 tokens. A character outside the Basic
/// Multilingual Plane, outside a string, is two tokens, as JavaScript reads each of its UTF-16
/// halves; each is written as U+FFFD, as a half alone is.
pub fn tokenize_power_query(expression: &str) -> Vec<Token> {
    let source = clamp_utf16(expression, MAX_EXPRESSION_LENGTH);
    let source: &str = &source;
    let bytes = source.as_bytes();
    let mut tokens: Vec<Token> = Vec::new();
    let mut index = 0;
    while index < source.len() && tokens.len() < MAX_TOKENS {
        let Some(c) = source.get(index..).and_then(|rest| rest.chars().next()) else {
            break;
        };
        if is_js_white_space(c) {
            index += c.len_utf8();
            continue;
        }
        if c == '/' && bytes.get(index + 1) == Some(&b'/') {
            index = source
                .get(index..)
                .and_then(|rest| rest.find('\n'))
                .map_or(source.len(), |end| index + end + 1);
            continue;
        }
        if c == '/' && bytes.get(index + 1) == Some(&b'*') {
            index = source
                .get(index + 2..)
                .and_then(|rest| rest.find("*/"))
                .map_or(source.len(), |end| index + 2 + end + 2);
            continue;
        }
        if c == '"' {
            let (text, end) = read_string_literal(source, index);
            tokens.push(Token::new(TokenKind::String, text));
            index = end;
            continue;
        }
        // A quoted name: #"Changed Type".
        if c == '#' && bytes.get(index + 1) == Some(&b'"') {
            let (text, end) = read_string_literal(source, index + 1);
            tokens.push(Token {
                is_quoted: true,
                ..Token::new(TokenKind::Name, text)
            });
            index = end;
            continue;
        }
        if let Some(length) = name_length(bytes, index) {
            let name = source.get(index..index + length).unwrap_or_default();
            tokens.push(Token::new(TokenKind::Name, name));
            index += length;
            continue;
        }
        if let Some(length) = number_length(bytes, index) {
            let number = source.get(index..index + length).unwrap_or_default();
            tokens.push(Token::new(TokenKind::Number, number));
            index += length;
            continue;
        }
        if let Some(pair) = source
            .get(index..index + 2)
            .filter(|pair| TWO_CHARACTER_PUNCTUATION.contains(pair))
        {
            tokens.push(Token::new(TokenKind::Punct, pair));
            index += 2;
            continue;
        }
        if c.len_utf16() == 2 {
            tokens.push(Token::new(TokenKind::Punct, "\u{FFFD}"));
            if tokens.len() < MAX_TOKENS {
                tokens.push(Token::new(TokenKind::Punct, "\u{FFFD}"));
            }
        } else {
            tokens.push(Token::new(TokenKind::Punct, c));
        }
        index += c.len_utf8();
    }
    tokens
}

/// The closing bracket of an opening one (`OPENERS`).
fn closer_of(value: &str) -> Option<&'static str> {
    match value {
        "(" => Some(")"),
        "[" => Some("]"),
        "{" => Some("}"),
        _ => None,
    }
}

fn is_punct(token: Option<&Token>, value: &str) -> bool {
    token.is_some_and(|token| token.kind == TokenKind::Punct && token.value == value)
}

/// The token that closes the bracket at `open`, or `end` (`findClose`). A closing bracket of
/// another kind is passed over.
fn find_close(tokens: &[Token], open: usize, end: usize) -> usize {
    let mut stack: Vec<&'static str> = Vec::new();
    for index in open..end {
        let Some(token) = tokens.get(index) else {
            break;
        };
        if token.kind != TokenKind::Punct {
            continue;
        }
        if let Some(closer) = closer_of(&token.value) {
            stack.push(closer);
        } else if stack.last() == Some(&token.value.as_str()) {
            stack.pop();
            if stack.is_empty() {
                return index;
            }
        }
    }
    end
}

/// The top-level parts between `open` and `close`, split on commas, as `[start, end)` ranges
/// (`splitParts`).
fn split_parts(tokens: &[Token], open: usize, close: usize) -> Vec<(usize, usize)> {
    let mut parts = Vec::new();
    let mut start = open + 1;
    let mut depth: i64 = 0;
    for index in open + 1..close {
        let Some(token) = tokens.get(index) else {
            break;
        };
        if token.kind == TokenKind::Punct && closer_of(&token.value).is_some() {
            depth += 1;
        } else if token.kind == TokenKind::Punct && matches!(token.value.as_str(), ")" | "]" | "}")
        {
            depth -= 1;
        } else if depth == 0 && is_punct(Some(token), ",") {
            parts.push((start, index));
            start = index + 1;
        }
    }
    if start < close {
        parts.push((start, close));
    }
    parts
}

/// A parameter's value (`lookUpParameter`): by its name as written, else by the first whose name
/// differs only in case - M names are case-sensitive, but no two parameters differ by case alone.
fn look_up_parameter<'c>(name: &str, context: &'c PowerQueryContext) -> Option<&'c str> {
    if let Some((_, value)) = context.parameters.iter().find(|(key, _)| key == name) {
        return Some(value);
    }
    let lower = name.to_lowercase();
    context
        .parameters
        .iter()
        .find(|(key, _)| key.to_lowercase() == lower)
        .map(|(_, value)| value.as_str())
}

/// A part as text, where it is one: a string, a parameter, or the two joined with `&`
/// (`readText`). Anything else - a call, a step - is no text read here.
fn read_text(
    tokens: &[Token],
    (start, end): (usize, usize),
    context: &PowerQueryContext,
) -> Option<String> {
    let mut text = String::new();
    let mut expects_value = true;
    for index in start..end {
        let token = tokens.get(index)?;
        if expects_value {
            match token.kind {
                TokenKind::String => text.push_str(&token.value),
                TokenKind::Name => text.push_str(look_up_parameter(&token.value, context)?),
                TokenKind::Punct | TokenKind::Number => return None,
            }
            expects_value = false;
        } else if is_punct(Some(token), "&") {
            expects_value = true;
        } else {
            return None;
        }
    }
    (!expects_value).then_some(text)
}

/// A record's fields, by name in lower case, each as text where it is one.
type Fields = HashMap<String, Option<String>>;

/// A record literal's fields (`readRecord`): a later field of the same name stands.
fn read_record(tokens: &[Token], open: usize, close: usize, context: &PowerQueryContext) -> Fields {
    let mut fields = Fields::new();
    for (start, end) in split_parts(tokens, open, close) {
        let Some(name) = tokens.get(start) else {
            continue;
        };
        if name.kind != TokenKind::Name || !is_punct(tokens.get(start + 1), "=") {
            continue;
        }
        fields.insert(
            name.value.to_lowercase(),
            read_text(tokens, (start + 2, end), context),
        );
    }
    fields
}

/// A field's text, where it has some (`fields.get(name) || null`).
fn field<'f>(fields: &'f Fields, name: &str) -> Option<&'f str> {
    fields
        .get(name)
        .and_then(Option::as_deref)
        .filter(|text| !text.is_empty())
}

/// A name trimmed and cut to the longest kept, none when blank (`cut`).
fn cut(value: Option<&str>) -> Option<String> {
    let text = js_trim(value.unwrap_or_default());
    (!text.is_empty()).then(|| clamp_utf16(text, MAX_BI_NAME_LENGTH).into_owned())
}

/// Where a dataflow's navigation stands: the workspace and the dataflow picked so far
/// (`DataflowNavigation`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct DataflowNavigation {
    workspace_id: Option<String>,
    workspace_name: Option<String>,
    dataflow_id: Option<String>,
    dataflow_name: Option<String>,
}

/// Where a navigation stands (`Navigation`): a database's connector, and the database and schema
/// picked so far - or, after a dataflow connector, the workspace and dataflow picked so far.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Navigation {
    connector: Connector,
    host: Option<String>,
    database: Option<String>,
    schema: Option<String>,
    dataflow: Option<DataflowNavigation>,
}

/// The database SQL runs in, as its connector names it: as its server does (`defaultsOf`). A
/// dataflow is no database.
fn defaults_of(navigation: Option<&Navigation>) -> BiTableDefaults {
    match navigation {
        Some(navigation) if navigation.dataflow.is_none() => BiTableDefaults {
            database: if navigation.connector.keeps_database {
                cut(navigation.database.as_deref())
            } else {
                None
            },
            engine: Some(navigation.connector.engine.to_string()),
            host: cut(navigation.host.as_deref()),
            is_database_exact: true,
        },
        _ => BiTableDefaults::default(),
    }
}

/// A table a navigation picked, in `schema` (`tableOf`): in MySQL a schema is a database, so the
/// schema names both. The table's name is cut, not trimmed.
fn table_of(navigation: &Navigation, schema: Option<&str>, table: &str) -> BiTableRef {
    let schema = cut(schema);
    let database = if navigation.connector.engine == "mysql" && schema.is_some() {
        schema.clone()
    } else if navigation.connector.keeps_database {
        cut(navigation.database.as_deref())
    } else {
        None
    };
    BiTableRef {
        is_database_exact: database.is_some(),
        database,
        schema,
        table: clamp_utf16(table, MAX_BI_NAME_LENGTH).into_owned(),
        engine: Some(navigation.connector.engine.to_string()),
        host: cut(navigation.host.as_deref()),
        is_entity_set: false,
    }
}

/// Where each shared query's navigation ends, worked out once per read (`SharedNavigations`).
#[derive(Debug, Default)]
struct SharedNavigations {
    ended: HashMap<String, Option<Navigation>>,
    /// The queries being read now: a query that reads itself ends nowhere.
    reading: HashSet<String>,
}

/// One expression's tokens read in order (`PowerQueryReader`).
struct PowerQueryReader<'a> {
    tokens: &'a [Token],
    context: &'a PowerQueryContext,
    shared: &'a mut SharedNavigations,
    /// How many reads this one is inside ([`MAX_READ_DEPTH`]).
    depth: usize,
    navigation: Option<Navigation>,
    tables: Vec<BiTableRef>,
    sources: Vec<PowerQuerySource>,
    dataflow_entities: Vec<PowerQueryDataflowEntity>,
}

impl<'a> PowerQueryReader<'a> {
    fn new(
        tokens: &'a [Token],
        context: &'a PowerQueryContext,
        shared: &'a mut SharedNavigations,
        depth: usize,
    ) -> Self {
        Self {
            tokens,
            context,
            shared,
            depth,
            navigation: None,
            tables: Vec::new(),
            sources: Vec::new(),
            dataflow_entities: Vec::new(),
        }
    }

    /// The tokens from `start` to `end`, step after step (`read`).
    fn read(&mut self, start: usize, end: usize) {
        let tokens = self.tokens;
        let mut index = start;
        while index < end {
            let Some(token) = tokens.get(index) else {
                return;
            };
            let next = tokens.get(index + 1);
            if token.kind == TokenKind::Name && is_punct(next, "(") {
                index = self.read_call(&token.value.to_lowercase(), index, end);
                continue;
            }
            // A shared query named as a value: the next step starts where its navigation ends.
            if token.kind == TokenKind::Name
                && !is_punct(next, "=")
                && self.context.queries.contains_key(token.value.as_str())
            {
                if let Some(ended) = self.navigation_of(&token.value) {
                    self.navigation = Some(ended);
                }
                index += 1;
                continue;
            }
            // Item access on a value - Source{[Schema="dbo",Item="Orders"]} - not a list of records.
            if is_punct(Some(token), "{")
                && is_punct(next, "[")
                && index > start
                && is_value_before(tokens, index)
            {
                let close = find_close(tokens, index + 1, end);
                let fields = read_record(tokens, index + 1, close, self.context);
                self.navigate(&fields);
                index = close + 1;
                continue;
            }
            index += 1;
        }
    }

    /// Where a shared query's navigation ends (`navigationOf`): read once, and nowhere for a query
    /// that reads itself, or that is more reads deep than one follows.
    fn navigation_of(&mut self, name: &str) -> Option<Navigation> {
        if let Some(ended) = self.shared.ended.get(name) {
            return ended.clone();
        }
        if self.shared.reading.contains(name) || self.depth >= MAX_READ_DEPTH {
            return None;
        }
        self.shared.reading.insert(name.to_string());
        let tokens =
            tokenize_power_query(self.context.queries.get(name).map_or("", String::as_str));
        let mut reader =
            PowerQueryReader::new(&tokens, self.context, &mut *self.shared, self.depth + 1);
        reader.read(0, tokens.len());
        let navigation = reader.navigation;
        self.shared.reading.remove(name);
        self.shared
            .ended
            .insert(name.to_string(), navigation.clone());
        navigation
    }

    /// A call at `index`, read as what it is, and the index after it (`readCall`): past the call
    /// for a connector or SQL, and into its arguments for any other call, as they can hold a
    /// source.
    fn read_call(&mut self, name: &str, index: usize, end: usize) -> usize {
        let tokens = self.tokens;
        let open = index + 1;
        let close = find_close(tokens, open, end);
        let parts = split_parts(tokens, open, close);
        if let Some(found) = connector_named(name) {
            self.connect(found, &parts);
            return close + 1;
        }
        // A dataflow: its workspace, the dataflow and the entity are navigated next.
        if DATAFLOW_CONNECTORS.contains(&name) {
            self.navigation = Some(Navigation {
                connector: DATAFLOWS,
                host: None,
                database: None,
                schema: None,
                dataflow: Some(DataflowNavigation::default()),
            });
            return close + 1;
        }
        if name == NATIVE_QUERY {
            // The source first, so its navigation says which database the SQL runs in.
            if let Some(&(start, part_end)) = parts.first() {
                if self.depth < MAX_READ_DEPTH {
                    self.depth += 1;
                    self.read(start, part_end);
                    self.depth -= 1;
                }
            }
            let sql = parts
                .get(1)
                .and_then(|&part| read_text(tokens, part, self.context));
            if let Some(sql) = sql.filter(|sql| !sql.is_empty()) {
                let defaults = defaults_of(self.navigation.as_ref());
                self.tables.extend(read_sql_tables(&sql, &defaults));
            }
            return close + 1;
        }
        if SQL_QUERIES.contains(&name) {
            self.navigation = None;
            let sql = parts
                .get(1)
                .and_then(|&part| read_text(tokens, part, self.context));
            if let Some(sql) = sql.filter(|sql| !sql.is_empty()) {
                self.tables
                    .extend(read_sql_tables(&sql, &BiTableDefaults::default()));
            }
            return close + 1;
        }
        if is_not_a_database(name) {
            self.navigation = None;
        }
        index + 1
    }

    /// A connector's call (`connect`): where it connects, its options' SQL, and - for Databricks -
    /// their default catalog and schema.
    fn connect(&mut self, found: Connector, parts: &[(usize, usize)]) {
        let tokens = self.tokens;
        let context = self.context;
        let argument = |position: Option<usize>| -> Option<String> {
            let part = *parts.get(position?)?;
            cut(read_text(tokens, part, context).as_deref())
        };
        let host = if found.reads_entity_sets {
            cut(host_of_url(argument(found.host_argument).as_deref()).as_deref())
        } else {
            argument(found.host_argument)
        };
        let mut navigation = Navigation {
            connector: found,
            host,
            database: argument(found.database_argument),
            schema: None,
            dataflow: None,
        };
        let mut sql: Option<String> = None;
        for &(start, part_end) in parts {
            if is_punct(tokens.get(start), "[") {
                let close = find_close(tokens, start, part_end);
                let options = read_record(tokens, start, close, context);
                if let Some(query) = field(&options, "query") {
                    sql = Some(query.to_string());
                }
                if found.engine == "databricks" {
                    navigation.database = cut(field(&options, "catalog")).or(navigation.database);
                    navigation.schema = cut(field(&options, "database")).or(navigation.schema);
                }
            }
        }
        self.add_source(PowerQuerySource {
            engine: found.engine.to_string(),
            host: navigation.host.clone(),
            database: if found.keeps_database {
                navigation.database.clone()
            } else {
                None
            },
        });
        let defaults = defaults_of(Some(&navigation));
        self.navigation = Some(navigation);
        if let Some(sql) = sql {
            self.tables.extend(read_sql_tables(&sql, &defaults));
        }
    }

    /// A source kept once, by its engine, host and database in lower case (`addSource`).
    fn add_source(&mut self, source: PowerQuerySource) {
        let key = source_key(&source);
        if !self.sources.iter().any(|known| source_key(known) == key) {
            self.sources.push(source);
        }
    }

    /// One navigation step (`navigate`): a level down, a table, or a dataflow's step.
    fn navigate(&mut self, fields: &Fields) {
        let Some(navigation) = self.navigation.as_mut() else {
            return;
        };
        if let Some(dataflow) = navigation.dataflow.as_mut() {
            navigate_dataflow(dataflow, fields, &mut self.dataflow_entities);
            return;
        }
        let schema = field(fields, "schema");
        let item = field(fields, "item");
        let name = field(fields, "name");
        let kind = field(fields, "kind").unwrap_or_default().to_lowercase();
        // SQL Server, PostgreSQL, MySQL, Oracle, Teradata: the schema and the table in one step.
        if let (Some(schema), Some(item)) = (schema, item) {
            self.tables.push(table_of(navigation, Some(schema), item));
            return;
        }
        // Dataverse's OData connectors pick a table by its entity set; any other step - its group
        // ({[Group="entities"]}) - picks none.
        if navigation.connector.reads_entity_sets {
            if let Some(entity_set) = cut(field(fields, "entitysetname")) {
                self.tables.push(BiTableRef {
                    database: None,
                    schema: None,
                    table: entity_set,
                    engine: Some(navigation.connector.engine.to_string()),
                    host: cut(navigation.host.as_deref()),
                    is_database_exact: false,
                    is_entity_set: true,
                });
            }
            return;
        }
        // A hierarchical navigation's schema step: its tables come next.
        if let (Some(schema), None) = (schema, name) {
            navigation.schema = Some(schema.to_string());
            return;
        }
        let Some(label) = name.or(item) else {
            return;
        };
        if kind == "database" {
            navigation.database = Some(label.to_string());
            navigation.schema = None;
            return;
        }
        if kind == "schema" {
            navigation.schema = Some(label.to_string());
            return;
        }
        if TABLE_KINDS.contains(&kind.as_str())
            || (kind.is_empty() && item.is_some() && name.is_none())
        {
            let table = table_of(navigation, navigation.schema.as_deref(), label);
            self.tables.push(table);
            return;
        }
        if !kind.is_empty() {
            // A function, a cube, a sheet: no table.
            return;
        }
        // A Name with no Kind (Redshift, BigQuery's project): the next level down.
        if navigation.connector.navigates_databases && navigation.database.is_none() {
            navigation.database = Some(label.to_string());
        } else if navigation.schema.is_none() && navigation.connector.engine != "mysql" {
            navigation.schema = Some(label.to_string());
        } else {
            let table = table_of(navigation, navigation.schema.as_deref(), label);
            self.tables.push(table);
        }
    }
}

/// Whether the token before `index` is a value an item access reads from (`isValueBefore`): a
/// name, or what a bracket closes.
fn is_value_before(tokens: &[Token], index: usize) -> bool {
    let Some(before) = index.checked_sub(1).and_then(|before| tokens.get(before)) else {
        return false;
    };
    before.kind == TokenKind::Name
        || is_punct(Some(before), ")")
        || is_punct(Some(before), "]")
        || is_punct(Some(before), "}")
}

/// `<engine>\0<host>\0<database>`, in lower case.
fn source_key(source: &PowerQuerySource) -> String {
    [
        Some(source.engine.as_str()),
        source.host.as_deref(),
        source.database.as_deref(),
    ]
    .map(|part| part.unwrap_or_default().to_lowercase())
    .join("\u{0}")
}

/// One navigation step of a dataflow (`navigateDataflow`): its workspace, the dataflow - each by
/// id or by name, as Power BI Desktop and parameters write them - or the entity it reads. Any
/// other step (`{[Id="Workspaces"]}`) is a level.
fn navigate_dataflow(
    dataflow: &mut DataflowNavigation,
    fields: &Fields,
    entities: &mut Vec<PowerQueryDataflowEntity>,
) {
    let workspace_id = cut(field(fields, "workspaceid"));
    let workspace_name = cut(field(fields, "workspacename"));
    let dataflow_id = cut(field(fields, "dataflowid"));
    let dataflow_name = cut(field(fields, "dataflowname"));
    let entity = cut(field(fields, "entity"));
    if workspace_id.is_some() || workspace_name.is_some() {
        dataflow.workspace_id = workspace_id.map(|id| id.to_lowercase());
        dataflow.workspace_name = workspace_name;
        dataflow.dataflow_id = None;
        dataflow.dataflow_name = None;
        return;
    }
    if dataflow_id.is_some() || dataflow_name.is_some() {
        dataflow.dataflow_id = dataflow_id.map(|id| id.to_lowercase());
        dataflow.dataflow_name = dataflow_name;
        return;
    }
    if let Some(entity) = entity {
        if dataflow.dataflow_id.is_some() || dataflow.dataflow_name.is_some() {
            entities.push(PowerQueryDataflowEntity {
                workspace_id: dataflow.workspace_id.clone(),
                workspace_name: dataflow.workspace_name.clone(),
                dataflow_id: dataflow.dataflow_id.clone(),
                dataflow_name: dataflow.dataflow_name.clone(),
                entity,
            });
        }
    }
}

/// One expression read with the dataset's shared navigations (`readWith`).
fn read_with(
    expression: &str,
    context: &PowerQueryContext,
    shared: &mut SharedNavigations,
) -> PowerQueryRead {
    let tokens = tokenize_power_query(expression);
    let mut reader = PowerQueryReader::new(&tokens, context, shared, 0);
    reader.read(0, tokens.len());
    PowerQueryRead {
        tables: reader.tables,
        sources: reader.sources,
        dataflow_entities: unique_dataflow_entities(reader.dataflow_entities),
    }
}

/// What a Power Query expression reads, with the parameters and shared queries it may name
/// (`readPowerQuery`).
pub fn read_power_query(expression: &str, context: &PowerQueryContext) -> PowerQueryRead {
    read_with(expression, context, &mut SharedNavigations::default())
}

/// The tables a Power Query expression reads (`readPowerQueryTables`).
pub fn read_power_query_tables(expression: &str, context: &PowerQueryContext) -> Vec<BiTableRef> {
    read_power_query(expression, context).tables
}

/// A parameter's value, where the expression is a text parameter's (`readPowerQueryParameter`):
/// `"sql01.acme.com" meta [IsParameterQuery=true, Type="Text", ...]`.
pub fn read_power_query_parameter(expression: &str) -> Option<String> {
    let tokens = tokenize_power_query(expression);
    let (Some(text), Some(meta)) = (tokens.first(), tokens.get(1)) else {
        return None;
    };
    if text.kind != TokenKind::String
        || meta.kind != TokenKind::Name
        || meta.value.to_lowercase() != "meta"
        || !is_punct(tokens.get(2), "[")
    {
        return None;
    }
    let close = find_close(&tokens, 2, tokens.len());
    let mut fields = Fields::new();
    for (start, end) in split_parts(&tokens, 2, close) {
        let Some(name) = tokens.get(start) else {
            continue;
        };
        if name.kind == TokenKind::Name && is_punct(tokens.get(start + 1), "=") {
            let value = tokens
                .get(start + 2)
                .filter(|_| end == start + 3)
                .map(|value| value.value.to_lowercase());
            fields.insert(name.value.to_lowercase(), value);
        }
    }
    (fields.get("isparameterquery").and_then(Option::as_deref) == Some("true"))
        .then(|| text.value.clone())
}

/// The names an expression reads that it does not define itself (`readPowerQueryReferences`):
/// the queries, parameters and functions it uses, each once, in order. A step it defines is named
/// before an `=`.
pub fn read_power_query_references(expression: &str) -> Vec<String> {
    let tokens = tokenize_power_query(expression);
    let mut defined: HashSet<&str> = HashSet::new();
    let mut used: Vec<&str> = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if token.kind != TokenKind::Name
            || (!token.is_quoted && KEYWORDS.contains(&token.value.as_str()))
        {
            continue;
        }
        if is_punct(tokens.get(index + 1), "=") {
            defined.insert(&token.value);
        } else {
            used.push(&token.value);
        }
    }
    let mut seen = HashSet::new();
    used.into_iter()
        .filter(|name| seen.insert(*name) && !defined.contains(name))
        .map(str::to_string)
        .collect()
}

/// What a dataset reads (`readPowerQueryDataset`): its tables' expressions and the shared queries
/// they read from, ten deep, with its parameters standing where they are named; and each
/// database its connector calls name.
pub fn read_power_query_dataset(dataset: &PowerQueryDataset) -> PowerQueryRead {
    let mut context = PowerQueryContext::default();
    for shared in &dataset.expressions {
        if shared.name.is_empty() || shared.expression.is_empty() {
            continue;
        }
        match read_power_query_parameter(&shared.expression) {
            Some(value) => context.set_parameter(&shared.name, value),
            None => {
                context
                    .queries
                    .insert(shared.name.clone(), shared.expression.clone());
            }
        }
    }
    let mut shared = SharedNavigations::default();
    let mut found = PowerQueryRead::default();
    let mut followed: HashSet<String> = HashSet::new();
    for table in &dataset.tables {
        for source in &table.sources {
            read_expression(source, 0, &context, &mut shared, &mut found, &mut followed);
        }
    }
    found.dataflow_entities = unique_dataflow_entities(found.dataflow_entities);
    found
}

/// One expression of a dataset, and each shared query it names not followed yet
/// (`readExpression`).
fn read_expression(
    expression: &str,
    depth: usize,
    context: &PowerQueryContext,
    shared: &mut SharedNavigations,
    found: &mut PowerQueryRead,
    followed: &mut HashSet<String>,
) {
    let read = read_with(expression, context, shared);
    found.tables.extend(read.tables);
    found.sources.extend(read.sources);
    found.dataflow_entities.extend(read.dataflow_entities);
    if depth >= MAX_REFERENCE_DEPTH {
        return;
    }
    for name in read_power_query_references(expression) {
        let Some(query) = context.queries.get(&name) else {
            continue;
        };
        if followed.insert(name) {
            read_expression(query, depth + 1, context, shared, found, followed);
        }
    }
}

/// A section document as it is read: where the reading stands in it.
struct SectionReader<'a> {
    source: &'a str,
    index: usize,
}

impl SectionReader<'_> {
    fn rest(&self) -> &str {
        self.source.get(self.index..).unwrap_or_default()
    }

    fn starts_with(&self, prefix: &str) -> bool {
        self.rest().starts_with(prefix)
    }

    /// Past white space and comments (`skipSpace`).
    fn skip_space(&mut self) {
        loop {
            while let Some(c) = self.rest().chars().next().filter(|c| is_js_white_space(*c)) {
                self.index += c.len_utf8();
            }
            if self.starts_with("//") {
                self.index = self
                    .rest()
                    .find('\n')
                    .map_or(self.source.len(), |end| self.index + end + 1);
            } else if self.starts_with("/*") {
                self.index = self
                    .source
                    .get(self.index + 2..)
                    .and_then(|rest| rest.find("*/"))
                    .map_or(self.source.len(), |end| self.index + 2 + end + 2);
            } else {
                return;
            }
        }
    }

    /// To the semicolon that ends the member here - outside strings, quoted names, comments and
    /// brackets - or the document's end (`skipToEnd`).
    fn skip_to_end(&mut self) -> usize {
        let source = self.source;
        let bytes = source.as_bytes();
        let mut depth: usize = 0;
        while self.index < source.len() {
            let Some(c) = self.rest().chars().next() else {
                break;
            };
            if c == '"' || (c == '#' && bytes.get(self.index + 1) == Some(&b'"')) {
                let start = if c == '#' { self.index + 1 } else { self.index };
                self.index = read_string_literal(source, start).1;
                continue;
            }
            if self.starts_with("//") || self.starts_with("/*") {
                self.skip_space();
                continue;
            }
            match c {
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth = depth.saturating_sub(1),
                ';' if depth == 0 => return self.index,
                _ => {}
            }
            self.index += c.len_utf8();
        }
        source.len()
    }
}

/// The length of a member's name at `index`: `/^[A-Za-z_][A-Za-z0-9_.]*/` within the next 500
/// units (`SECTION_NAME`).
fn section_name_length(bytes: &[u8], index: usize) -> usize {
    let limit = index.saturating_add(NAME_WINDOW);
    if !byte_before(bytes, index, limit).is_some_and(is_name_start) {
        return 0;
    }
    let mut position = index + 1;
    while byte_before(bytes, position, limit).is_some_and(|b| is_name_part(b) || b == b'.') {
        position += 1;
    }
    position - index
}

/// The queries of a section document, as a dataflow's definition keeps them (its `pbi:mashup`
/// document): `section Section1; shared Orders = let ... in ...; shared #"Staging Orders" =
/// ...;` (`readPowerQuerySection`). Each member's name and expression, in order, of the first
/// 5,000,000 UTF-16 units and at most 2,000 members. A member ends at its semicolon - outside
/// strings, quoted names, comments and brackets - which nothing inside an expression writes.
pub fn read_power_query_section(document: &str) -> Vec<PowerQueryExpression> {
    let source = clamp_utf16(document, MAX_SECTION_LENGTH);
    let source: &str = &source;
    let mut reader = SectionReader { source, index: 0 };
    let mut members = Vec::new();
    reader.skip_space();
    if reader.starts_with("section") {
        reader.index = reader.skip_to_end() + 1;
    }
    while reader.index < source.len() && members.len() < MAX_SECTION_MEMBERS {
        reader.skip_space();
        // A member's attributes ([Description = "..."]) say nothing of what it reads.
        if reader.starts_with("[") {
            reader.index = reader
                .rest()
                .find(']')
                .map_or(source.len(), |close| reader.index + close + 1);
            reader.skip_space();
        }
        if reader.starts_with("shared")
            && source
                .get(reader.index + 6..)
                .and_then(|rest| rest.chars().next())
                .is_some_and(is_js_white_space)
        {
            reader.index += 6;
            reader.skip_space();
        }
        let name = if reader.starts_with("#\"") {
            let (text, end) = read_string_literal(source, reader.index + 1);
            reader.index = end;
            text
        } else {
            let length = section_name_length(source.as_bytes(), reader.index);
            let name = source
                .get(reader.index..reader.index + length)
                .unwrap_or_default();
            reader.index += length;
            name.to_string()
        };
        reader.skip_space();
        if name.is_empty() || !reader.starts_with("=") {
            // Not a member: on to the next semicolon.
            reader.index = reader.skip_to_end() + 1;
            continue;
        }
        reader.index += 1;
        let start = reader.index;
        let end = reader.skip_to_end();
        let expression = js_trim(source.get(start..end).unwrap_or_default());
        reader.index = end + 1;
        if !expression.is_empty() {
            members.push(PowerQueryExpression {
                name,
                expression: expression.to_string(),
            });
        }
    }
    members
}
