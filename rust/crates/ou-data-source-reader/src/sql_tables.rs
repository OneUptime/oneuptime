//! Dialect-aware SQL table extraction for Data Observability view lineage and BI queries.
//!
//! Shared between the server (`ou-domain-platform`) and custom probes (`ou-probe`) so view
//! definitions and BI queries are parsed identically everywhere.
//!
//! Key guarantees:
//! - Single-pass lexical stripping sets strings and quoted identifiers aside in lexical order
//!   with comments, so `--` or `#` inside a string literal never hides tables after it, and
//!   tables mentioned inside strings or comments are never drawn into lineage.
//! - BigQuery supports unbackticked project IDs with hyphens (`FROM my-project.shop.orders`),
//!   `#` line comments, double-quoted strings, triple-quoted strings (`'''...'''`, `"""..."""`),
//!   raw/bytes string prefixes, backslash escapes (`\'`, `\"`, `\\`), and single-backtick
//!   dotted names (`` `my-project.shop.orders` ``).
//! - ClickHouse and MySQL support `#` line comments and backslash escapes in single-quoted
//!   strings, and preserve dots inside quoted identifiers (`` `we-ird db`.`t.ab le` ``) without
//!   splitting them on `.`.

use ou_database_agent::js::{is_js_white_space, js_trim, utf16_prefix};
use std::collections::HashSet;

/// The longest name kept (`MAX_BI_NAME_LENGTH`).
pub const MAX_BI_NAME_LENGTH: usize = 240;
/// The most tables kept of one dashboard (`MAX_TABLES_PER_DASHBOARD`).
pub const MAX_TABLES_PER_DASHBOARD: usize = 200;

/// SQL dialect rules for comments, strings, quoted identifiers, and dotted names.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SqlTableDialect {
    /// Generic SQL (PostgreSQL, Snowflake, Redshift, Databricks, Athena, SQL Server, Oracle).
    #[default]
    Generic,
    /// Google BigQuery Standard SQL.
    BigQuery,
    /// ClickHouse SQL.
    ClickHouse,
    /// MySQL / MariaDB SQL.
    MySql,
}

impl SqlTableDialect {
    /// Maps an engine or store kind name to its [`SqlTableDialect`].
    pub fn from_engine(engine: Option<&str>) -> Self {
        match engine
            .map(str::trim)
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str()
        {
            "bigquery" | "google bigquery" | "google bigquery dataset" => Self::BigQuery,
            "clickhouse" => Self::ClickHouse,
            "mysql" | "mariadb" => Self::MySql,
            _ => Self::Generic,
        }
    }

    const fn has_hash_comment(self) -> bool {
        matches!(self, Self::BigQuery | Self::MySql | Self::ClickHouse)
    }

    const fn has_backslash_string_escape(self) -> bool {
        matches!(self, Self::BigQuery | Self::MySql | Self::ClickHouse)
    }

    const fn has_backslash_ident_escape(self) -> bool {
        matches!(self, Self::BigQuery | Self::ClickHouse)
    }

    const fn splits_quoted_dots(self) -> bool {
        matches!(self, Self::BigQuery)
    }

    const fn allows_dashed_bare_first_part(self) -> bool {
        matches!(self, Self::BigQuery)
    }
}

/// A table as a BI tool or SQL query names it (`BiTableRef`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BiTableRef {
    /// Its database (or BigQuery project).
    pub database: Option<String>,
    /// Its schema (or BigQuery dataset / ClickHouse database).
    pub schema: Option<String>,
    /// Its name.
    pub table: String,
    /// The engine, when the tool says.
    pub engine: Option<String>,
    /// The host, when the tool says.
    pub host: Option<String>,
    /// The database is named as its server names it: only an exact name rules others out.
    pub is_database_exact: bool,
    /// The name is a Dataverse entity set (`accounts`), matched through entity set names.
    pub is_entity_set: bool,
}

/// What a query's tables are read with (`BiTableDefaults`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BiTableDefaults {
    /// The database a name without one is in.
    pub database: Option<String>,
    /// The engine.
    pub engine: Option<String>,
    /// The host.
    pub host: Option<String>,
    /// The database is named as its server names it.
    pub is_database_exact: bool,
}

/// Words that end a list of tables rather than alias one.
const NOT_AN_ALIAS: [&str; 29] = [
    "where",
    "group",
    "order",
    "having",
    "limit",
    "join",
    "inner",
    "left",
    "right",
    "full",
    "cross",
    "outer",
    "on",
    "union",
    "except",
    "intersect",
    "window",
    "qualify",
    "lateral",
    "natural",
    "using",
    "with",
    "for",
    "offset",
    "fetch",
    "pivot",
    "unpivot",
    "tablesample",
    "select",
];

fn cut(text: &str) -> String {
    utf16_prefix(text, MAX_BI_NAME_LENGTH).to_string()
}

fn is_ascii_ident_start(ch: char) -> bool {
    ch.is_ascii_alphabetic() || ch == '_'
}

fn is_ascii_ident_cont(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '_' | '$' | '#' | '@')
}

fn is_ascii_word_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

fn is_not_an_alias(word: &str, dialect: SqlTableDialect) -> bool {
    let unquoted = unquote(word, dialect);
    NOT_AN_ALIAS.contains(&unquoted.to_ascii_lowercase().as_str())
}

/// A name without its quotes (`unquote`), unescaping doubled quotes and dialect escapes.
fn unquote(part: &str, dialect: SqlTableDialect) -> String {
    let trimmed = js_trim(part);
    let mut chars = trimmed.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let expected_close = match first {
        '"' => '"',
        '`' => '`',
        '[' => ']',
        _ => return trimmed.to_string(),
    };
    let Some(last) = chars.next_back() else {
        return trimmed.to_string();
    };
    if last != expected_close {
        return trimmed.to_string();
    }
    let inner = chars.as_str();
    let mut out = String::with_capacity(inner.len());
    let mut iter = inner.chars().peekable();
    while let Some(ch) = iter.next() {
        if dialect.has_backslash_ident_escape() && first != '[' && ch == '\\' {
            if let Some(next) = iter.next() {
                out.push(next);
            }
            continue;
        }
        if ch == expected_close && iter.peek() == Some(&expected_close) {
            let _ = iter.next();
            out.push(expected_close);
            continue;
        }
        out.push(ch);
    }
    out
}

/// Checks for a BigQuery string prefix (`r`, `b`, `rb`, `br`, case-insensitive) starting at `i`
/// when not immediately preceded by an identifier character. Returns the index of the opening
/// quote (`'` or `"`) if a prefixed string starts here.
fn bigquery_prefixed_string_quote(chars: &[char], i: usize) -> Option<usize> {
    if i > 0 && is_ascii_ident_cont(chars[i - 1]) {
        return None;
    }
    let is_rb = |c: char| matches!(c, 'r' | 'R' | 'b' | 'B');
    if !is_rb(chars[i]) {
        return None;
    }
    if matches!(chars.get(i + 1), Some('\'' | '"')) {
        return Some(i + 1);
    }
    if let (Some(&second), Some('\'' | '"')) = (chars.get(i + 1), chars.get(i + 2)) {
        if is_rb(second) && !chars[i].eq_ignore_ascii_case(&second) {
            return Some(i + 2);
        }
    }
    None
}

/// Scans a single- or triple-quoted string starting at `quote_idx`. Returns index past the closing
/// delimiter (or `chars.len()` if unclosed).
fn skip_string_literal(chars: &[char], quote_idx: usize, dialect: SqlTableDialect) -> usize {
    let quote = chars[quote_idx];
    let is_triple = dialect == SqlTableDialect::BigQuery
        && chars.get(quote_idx + 1) == Some(&quote)
        && chars.get(quote_idx + 2) == Some(&quote);
    let backslash_escapes = dialect.has_backslash_string_escape();
    if is_triple {
        let mut i = quote_idx + 3;
        while i < chars.len() {
            if backslash_escapes && chars[i] == '\\' && i + 1 < chars.len() {
                i += 2;
                continue;
            }
            if chars[i] == quote
                && chars.get(i + 1) == Some(&quote)
                && chars.get(i + 2) == Some(&quote)
            {
                return i + 3;
            }
            i += 1;
        }
        return chars.len();
    }
    let mut i = quote_idx + 1;
    while i < chars.len() {
        if backslash_escapes && chars[i] == '\\' && i + 1 < chars.len() {
            i += 2;
            continue;
        }
        if chars[i] == quote {
            if (!backslash_escapes || quote == '\'') && chars.get(i + 1) == Some(&quote) {
                i += 2;
                continue;
            }
            return i + 1;
        }
        i += 1;
    }
    chars.len()
}

/// Scans a quoted identifier (`` `...` ``, `"..."`, `[...]`) starting at `start` and returns the
/// index past the closing delimiter (or `None` if unclosed).
fn skip_quoted_ident(chars: &[char], start: usize, dialect: SqlTableDialect) -> Option<usize> {
    let open = chars[start];
    let close = match open {
        '"' => '"',
        '`' => '`',
        '[' => ']',
        _ => return None,
    };
    let backslash_escapes = dialect.has_backslash_ident_escape() && open != '[';
    let mut i = start + 1;
    while i < chars.len() {
        if backslash_escapes && chars[i] == '\\' && i + 1 < chars.len() {
            i += 2;
            continue;
        }
        if chars[i] == close {
            if chars.get(i + 1) == Some(&close) {
                i += 2;
                continue;
            }
            return Some(i + 1);
        }
        i += 1;
    }
    None
}

/// Single-pass lexical stripper: sets comments, template tags, and string literals aside in
/// lexical order while preserving quoted identifiers verbatim.
fn strip_sql_comments_and_strings(sql: &str, dialect: SqlTableDialect) -> String {
    let chars: Vec<char> = sql.chars().collect();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0;
    while i < chars.len() {
        // BigQuery r'...', b"...", rb'''...''' strings.
        if dialect == SqlTableDialect::BigQuery {
            if let Some(quote_idx) = bigquery_prefixed_string_quote(&chars, i) {
                i = skip_string_literal(&chars, quote_idx, dialect);
                out.push_str("''");
                continue;
            }
        }
        match chars[i] {
            '\'' => {
                i = skip_string_literal(&chars, i, dialect);
                out.push_str("''");
            }
            '"' if dialect == SqlTableDialect::BigQuery => {
                i = skip_string_literal(&chars, i, dialect);
                out.push_str("''");
            }
            '"' | '`' | '[' => {
                if let Some(end) = skip_quoted_ident(&chars, i, dialect) {
                    for &ch in &chars[i..end] {
                        out.push(ch);
                    }
                    i = end;
                } else {
                    out.push(chars[i]);
                    i += 1;
                }
            }
            '-' if chars.get(i + 1) == Some(&'-') => {
                i += 2;
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
                out.push(' ');
            }
            '#' if dialect.has_hash_comment() => {
                i += 1;
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
                out.push(' ');
            }
            '/' if chars.get(i + 1) == Some(&'*') => {
                i += 2;
                while i < chars.len() {
                    if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                        i += 2;
                        break;
                    }
                    i += 1;
                }
                out.push(' ');
            }
            '{' if chars.get(i + 1) == Some(&'{') => {
                let mut j = i + 2;
                while j < chars.len() && chars[j] != '}' {
                    j += 1;
                }
                if chars.get(j) == Some(&'}') && chars.get(j + 1) == Some(&'}') {
                    out.push(' ');
                    i = j + 2;
                } else {
                    out.push(chars[i]);
                    i += 1;
                }
            }
            other => {
                out.push(other);
                i += 1;
            }
        }
    }
    out
}

fn skip_js_ws(chars: &[char], mut i: usize) -> usize {
    while i < chars.len() && is_js_white_space(chars[i]) {
        i += 1;
    }
    i
}

/// Scans one identifier part (quoted or bare) at `start`. Returns `(end_index, is_quoted)`.
fn scan_ident_part(
    chars: &[char],
    start: usize,
    dialect: SqlTableDialect,
    allow_dash_in_bare: bool,
) -> Option<(usize, bool)> {
    let ch = *chars.get(start)?;
    if matches!(ch, '"' | '`' | '[') {
        let end = skip_quoted_ident(chars, start, dialect)?;
        // Empty quoted identifier like `""` is not a name (matches `"[^"]+"`).
        if end <= start + 2 {
            return None;
        }
        return Some((end, true));
    }
    if !is_ascii_ident_start(ch) {
        return None;
    }
    let mut i = start + 1;
    while i < chars.len()
        && (is_ascii_ident_cont(chars[i]) || (allow_dash_in_bare && chars[i] == '-'))
    {
        i += 1;
    }
    Some((i, false))
}

/// Scans a qualified name (1 to 4 dot-separated identifier parts) starting at `start`.
/// In BigQuery, allows dashes in a bare first segment only when followed by `.dataset.table`.
fn scan_qualified_name(
    chars: &[char],
    start: usize,
    dialect: SqlTableDialect,
) -> Option<(usize, Vec<(String, bool)>)> {
    let (first_end, first_quoted) = if dialect.allows_dashed_bare_first_part()
        && chars.get(start).is_some_and(|&c| is_ascii_ident_start(c))
    {
        let (dashed_end, _) = scan_ident_part(chars, start, dialect, true)?;
        let (plain_end, _) = scan_ident_part(chars, start, dialect, false)?;
        if dashed_end > plain_end {
            // Only accept a bare dashed project id when followed by `.dataset.table`.
            let after_dot1 = skip_js_ws(chars, dashed_end);
            let is_three_part = chars.get(after_dot1) == Some(&'.') && {
                let p2_start = skip_js_ws(chars, after_dot1 + 1);
                scan_ident_part(chars, p2_start, dialect, false).is_some_and(|(p2_end, _)| {
                    let after_dot2 = skip_js_ws(chars, p2_end);
                    chars.get(after_dot2) == Some(&'.') && {
                        let p3_start = skip_js_ws(chars, after_dot2 + 1);
                        scan_ident_part(chars, p3_start, dialect, false).is_some()
                    }
                })
            };
            if is_three_part {
                (dashed_end, false)
            } else {
                (plain_end, false)
            }
        } else {
            (plain_end, false)
        }
    } else {
        scan_ident_part(chars, start, dialect, false)?
    };

    let mut parts = vec![(chars[start..first_end].iter().collect(), first_quoted)];
    let mut end = first_end;
    for _ in 0..3 {
        let dot_pos = skip_js_ws(chars, end);
        if chars.get(dot_pos) != Some(&'.') {
            break;
        }
        let next_start = skip_js_ws(chars, dot_pos + 1);
        let Some((next_end, next_quoted)) = scan_ident_part(chars, next_start, dialect, false)
        else {
            break;
        };
        parts.push((chars[next_start..next_end].iter().collect(), next_quoted));
        end = next_end;
    }
    Some((end, parts))
}

fn build_table_ref(
    raw_parts: Vec<(String, bool)>,
    defaults: &BiTableDefaults,
    dialect: SqlTableDialect,
) -> Option<BiTableRef> {
    let mut parts: Vec<String> = raw_parts
        .into_iter()
        .flat_map(|(raw, is_quoted)| {
            let unquoted = unquote(&raw, dialect);
            if is_quoted && dialect.splits_quoted_dots() && unquoted.contains('.') {
                unquoted.split('.').map(str::to_string).collect::<Vec<_>>()
            } else {
                vec![unquoted]
            }
        })
        .filter(|part| !part.is_empty())
        .collect();
    if parts.len() == 4 {
        parts.remove(0);
    }
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    let count = parts.len();
    let database = if count == 3 {
        Some(cut(&parts[0]))
    } else {
        defaults.database.clone().filter(|name| !name.is_empty())
    };
    let is_database_exact = database.is_some() && (count == 3 || defaults.is_database_exact);
    Some(BiTableRef {
        schema: (count >= 2).then(|| cut(&parts[count - 2])),
        table: cut(&parts[count - 1]),
        database,
        engine: defaults.engine.clone().filter(|engine| !engine.is_empty()),
        host: defaults.host.clone().filter(|host| !host.is_empty()),
        is_database_exact,
        is_entity_set: false,
    })
}

/// A table's name as written - `table`, `schema.table`, `database.schema.table`, quoted any way
/// SQL quotes it - with `defaults` for what it leaves out (`readQualifiedName`), using `dialect`.
pub fn read_qualified_name_for_dialect(
    value: &str,
    defaults: &BiTableDefaults,
    dialect: SqlTableDialect,
) -> Option<BiTableRef> {
    let chars: Vec<char> = value.chars().collect();
    let start = skip_js_ws(&chars, 0);
    let (_, raw_parts) = scan_qualified_name(&chars, start, dialect)?;
    build_table_ref(raw_parts, defaults, dialect)
}

/// A table's name as written (`readQualifiedName`), deriving the SQL dialect from `defaults.engine`.
pub fn read_qualified_name(value: &str, defaults: &BiTableDefaults) -> Option<BiTableRef> {
    let dialect = SqlTableDialect::from_engine(defaults.engine.as_deref());
    read_qualified_name_for_dialect(value, defaults, dialect)
}

fn match_ascii_keyword(chars: &[char], pos: usize, kw: &str) -> Option<usize> {
    if pos > 0 && is_ascii_word_char(chars[pos - 1]) {
        return None;
    }
    let kw_bytes = kw.as_bytes();
    if pos + kw_bytes.len() > chars.len() {
        return None;
    }
    for (offset, &expected) in kw_bytes.iter().enumerate() {
        let ch = chars[pos + offset];
        if !ch.is_ascii() || !(ch as u8).eq_ignore_ascii_case(&expected) {
            return None;
        }
    }
    let end = pos + kw_bytes.len();
    if end < chars.len() && is_ascii_word_char(chars[end]) {
        return None;
    }
    Some(end)
}

/// Collects CTE names declared with `WITH [RECURSIVE] name AS (` or `, name AS (`.
fn collect_cte_names(chars: &[char]) -> HashSet<String> {
    let mut ctes = HashSet::new();
    let mut i = 0;
    while i < chars.len() {
        let candidate_start = if let Some(after_with) = match_ascii_keyword(chars, i, "WITH") {
            let ws1 = skip_js_ws(chars, after_with);
            if ws1 == after_with {
                None
            } else if let Some(after_rec) = match_ascii_keyword(chars, ws1, "RECURSIVE") {
                let ws2 = skip_js_ws(chars, after_rec);
                (ws2 > after_rec).then_some(ws2)
            } else {
                Some(ws1)
            }
        } else if chars[i] == ',' {
            Some(skip_js_ws(chars, i + 1))
        } else {
            None
        };

        if let Some(name_start) = candidate_start {
            if name_start < chars.len() && is_ascii_ident_start(chars[name_start]) {
                let mut name_end = name_start + 1;
                while name_end < chars.len() && is_ascii_word_char(chars[name_end]) {
                    name_end += 1;
                }
                let ws_after_name = skip_js_ws(chars, name_end);
                if ws_after_name > name_end {
                    if let Some(after_as) = match_ascii_keyword(chars, ws_after_name, "AS") {
                        let open_paren = skip_js_ws(chars, after_as);
                        if chars.get(open_paren) == Some(&'(') {
                            let name: String = chars[name_start..name_end]
                                .iter()
                                .map(|c| c.to_ascii_lowercase())
                                .collect();
                            ctes.insert(name);
                            i = open_paren + 1;
                            continue;
                        }
                    }
                }
            }
        }
        i += 1;
    }
    ctes
}

type CommaTableEntry = (usize, Option<String>, Vec<(String, bool)>);

/// Attempts to parse `, <qualified_name>` or `[AS] <alias>, <qualified_name>` anchored at `rest`.
/// Returns `Some((next_pos, alias_opt, raw_parts))` when a comma-listed table follows.
fn scan_next_in_list(
    chars: &[char],
    rest: usize,
    dialect: SqlTableDialect,
) -> Option<CommaTableEntry> {
    let pos = skip_js_ws(chars, rest);
    let (comma_pos, alias) = if chars.get(pos) == Some(&',') {
        (pos, None)
    } else {
        let alias_start = if let Some(after_as) = match_ascii_keyword(chars, pos, "AS") {
            let ws = skip_js_ws(chars, after_as);
            if ws > after_as {
                ws
            } else {
                pos
            }
        } else {
            pos
        };
        let (alias_end, _) = scan_ident_part(chars, alias_start, dialect, false)?;
        let alias_text: String = chars[alias_start..alias_end].iter().collect();
        let after_alias = skip_js_ws(chars, alias_end);
        if chars.get(after_alias) != Some(&',') {
            return None;
        }
        (after_alias, Some(alias_text))
    };
    let table_start = skip_js_ws(chars, comma_pos + 1);
    let (table_end, parts) = scan_qualified_name(chars, table_start, dialect)?;
    Some((table_end, alias, parts))
}

/// The tables a query reads (`readSqlTables`) under an explicit [`SqlTableDialect`]: what follows
/// each `FROM` and `JOIN`, and the tables of a comma-separated list after one, with comments,
/// template tags and strings set aside and CTEs left out.
pub fn read_sql_tables_for_dialect(
    sql: &str,
    defaults: &BiTableDefaults,
    dialect: SqlTableDialect,
) -> Vec<BiTableRef> {
    let stripped = strip_sql_comments_and_strings(sql, dialect);
    let chars: Vec<char> = stripped.chars().collect();
    let ctes = collect_cte_names(&chars);
    let mut tables = Vec::new();

    let mut keep = |raw_parts: Vec<(String, bool)>| {
        if let Some(found) = build_table_ref(raw_parts, defaults, dialect) {
            let is_cte = found.schema.is_none() && ctes.contains(&found.table.to_ascii_lowercase());
            if !is_cte {
                tables.push(found);
            }
        }
    };

    let mut i = 0;
    while i < chars.len() {
        let after_kw = match_ascii_keyword(&chars, i, "FROM")
            .or_else(|| match_ascii_keyword(&chars, i, "JOIN"));
        let Some(after_kw) = after_kw else {
            i += 1;
            continue;
        };
        let name_start = skip_js_ws(&chars, after_kw);
        if name_start == after_kw {
            i = after_kw;
            continue;
        }
        let Some((name_end, raw_parts)) = scan_qualified_name(&chars, name_start, dialect) else {
            i = after_kw;
            continue;
        };
        keep(raw_parts);

        let mut rest = name_end;
        for _ in 0..50 {
            let Some((next_end, alias, next_parts)) = scan_next_in_list(&chars, rest, dialect)
            else {
                break;
            };
            let first_part = next_parts
                .first()
                .map(|(text, _)| text.as_str())
                .unwrap_or_default();
            if alias
                .as_deref()
                .is_some_and(|a| is_not_an_alias(a, dialect))
                || (next_parts.len() == 1 && is_not_an_alias(first_part, dialect))
            {
                break;
            }
            keep(next_parts);
            rest = next_end;
        }
        i = name_end;
    }

    tables
}

/// The tables a query reads (`readSqlTables`), deriving the SQL dialect from `defaults.engine`.
pub fn read_sql_tables(sql: &str, defaults: &BiTableDefaults) -> Vec<BiTableRef> {
    let dialect = SqlTableDialect::from_engine(defaults.engine.as_deref());
    read_sql_tables_for_dialect(sql, defaults, dialect)
}

/// `<database>\0<schema>\0<table>`, in lower case, an entity set apart (`getBiTableKey`).
pub fn bi_table_key(found: &BiTableRef) -> String {
    let mut parts: Vec<String> = [
        found.database.as_deref(),
        found.schema.as_deref(),
        Some(found.table.as_str()),
    ]
    .into_iter()
    .map(|part| part.unwrap_or_default().to_lowercase())
    .collect();
    if found.is_entity_set {
        parts.push("entity set".to_string());
    }
    parts.join("\u{0}")
}

/// `database.schema.table`, of what the name holds (`getBiTableName`).
pub fn bi_table_name(found: &BiTableRef) -> String {
    [
        found.database.as_deref(),
        found.schema.as_deref(),
        Some(found.table.as_str()),
    ]
    .into_iter()
    .flatten()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join(".")
}

/// Each table once, at most what one dashboard keeps (`uniqueTables`).
pub fn unique_tables(tables: Vec<BiTableRef>) -> Vec<BiTableRef> {
    let mut seen = HashSet::new();
    tables
        .into_iter()
        .filter(|found| seen.insert(bi_table_key(found)))
        .take(MAX_TABLES_PER_DASHBOARD)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(tables: &[BiTableRef]) -> Vec<String> {
        tables.iter().map(bi_table_name).collect()
    }

    #[test]
    fn clickhouse_handles_dashes_in_strings_and_dots_in_quoted_identifiers() {
        let ch = |sql: &str| {
            read_sql_tables_for_dialect(
                sql,
                &BiTableDefaults::default(),
                SqlTableDialect::ClickHouse,
            )
        };
        // '--' inside a single-quoted string on one line must NOT drop the FROM clause after it.
        assert_eq!(
            names(&ch("SELECT '--' AS s, id FROM shop.orders")),
            vec!["shop.orders"]
        );
        // ' FROM shop.logt -- x' inside a string must NOT create a fake source or drop the real one.
        assert_eq!(
            names(&ch(
                "SELECT ' FROM shop.logt -- x' AS s, id FROM shop.orders"
            )),
            vec!["shop.orders"]
        );
        // Backslash-escaped quotes inside ClickHouse strings stay inside the string.
        assert_eq!(
            names(&ch(
                r"SELECT 'don\'t FROM shop.fake' AS s, id FROM shop.orders"
            )),
            vec!["shop.orders"]
        );
        // A quoted ClickHouse identifier containing a dot is NOT split on '.'.
        let weird = ch("SELECT * FROM `we-ird db`.`t.ab le`");
        assert_eq!(weird.len(), 1);
        assert_eq!(weird[0].database, None);
        assert_eq!(weird[0].schema.as_deref(), Some("we-ird db"));
        assert_eq!(weird[0].table, "t.ab le");
    }

    #[test]
    fn bigquery_handles_unbackticked_dashed_projects_hash_comments_and_strings() {
        let bq = |sql: &str| {
            read_sql_tables_for_dialect(sql, &BiTableDefaults::default(), SqlTableDialect::BigQuery)
        };
        // Unbackticked project with hyphens.
        let unquoted = bq("SELECT * FROM lab-main-1.shop.orders");
        assert_eq!(unquoted.len(), 1);
        assert_eq!(unquoted[0].database.as_deref(), Some("lab-main-1"));
        assert_eq!(unquoted[0].schema.as_deref(), Some("shop"));
        assert_eq!(unquoted[0].table, "orders");
        assert!(unquoted[0].is_database_exact);

        // Single-backtick dotted BigQuery reference still splits on '.'.
        let backticked = bq("SELECT * FROM `lab-main-1.shop.orders`");
        assert_eq!(backticked.len(), 1);
        assert_eq!(backticked[0].database.as_deref(), Some("lab-main-1"));
        assert_eq!(backticked[0].schema.as_deref(), Some("shop"));
        assert_eq!(backticked[0].table, "orders");

        // '#' line comment ignored.
        assert_eq!(
            names(&bq("SELECT * FROM shop.orders # JOIN shop.fake2")),
            vec!["shop.orders"]
        );
        // Double-quoted strings, triple-quoted strings, backslash-escaped quotes, and raw strings ignored.
        assert_eq!(
            names(&bq(r#"SELECT "FROM shop.fake1" AS a FROM shop.orders"#)),
            vec!["shop.orders"]
        );
        assert_eq!(
            names(&bq(
                "SELECT '''SELECT * FROM shop.fake2''' AS a, \"\"\"JOIN shop.fake3\"\"\" AS b FROM shop.orders"
            )),
            vec!["shop.orders"]
        );
        assert_eq!(
            names(&bq(
                r#"SELECT 'it\'s FROM shop.fake4' AS a, r"FROM shop.fake5" AS b FROM shop.orders"#
            )),
            vec!["shop.orders"]
        );
    }

    #[test]
    fn mysql_ignores_hash_line_comments() {
        let found = read_sql_tables_for_dialect(
            "SELECT * FROM shop.orders # FROM shop.fake_commented",
            &BiTableDefaults::default(),
            SqlTableDialect::MySql,
        );
        assert_eq!(names(&found), vec!["shop.orders"]);
    }
}
