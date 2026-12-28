//! The tables a BI tool names, and the tables a query names (Node's `Bi/BiTables.ts`, at
//! `9d77202ce4e`): a table as the tool names it - its database, schema and name, and the engine and
//! host when the tool says - matched to a watched table afterwards ([`super::matching`]).

use crate::data_observability::js::{clamp_utf16, js_trim};
use regex_automata::meta::Regex;
use regex_automata::{Anchored, Input};
use std::collections::HashSet;
use std::sync::LazyLock;

/// The longest name kept.
pub const MAX_BI_NAME_LENGTH: usize = 240;
/// The most tables kept of one dashboard.
pub const MAX_TABLES_PER_DASHBOARD: usize = 200;

/// A table as a BI tool names it (`BiTableRef`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BiTableRef {
    /// Its database.
    pub database: Option<String>,
    /// Its schema.
    pub schema: Option<String>,
    /// Its name.
    pub table: String,
    /// The engine, when the tool says.
    pub engine: Option<String>,
    /// The host, when the tool says.
    pub host: Option<String>,
    /// The database is named as its server names it: only an exact name rules others out.
    pub is_database_exact: bool,
    /// The name is a Dataverse entity set (accounts), matched through the environment's own
    /// entity set names.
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

const IDENT: &str = r#"(?:"[^"]+"|`[^`]+`|\[[^\]]+\]|[A-Za-z_][A-Za-z0-9_$#@]*)"#;

/// White space as JavaScript's `\s` reads it ([`is_js_white_space`]): unlike Rust's `\s`, it holds
/// U+FEFF and not U+0085.
///
/// Node's patterns fold case without their `u` flag, which folds no character outside ASCII to
/// one inside it: so its keywords are matched with `(?i-u:...)`, and its letters are `[A-Za-z]`
/// with no `(?i)`, which would also take the Kelvin sign for a `k` and the long s for an `s`.
///
/// [`is_js_white_space`]: crate::data_observability::js::is_js_white_space
const WS: &str = r"[\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}]";

fn qualified() -> String {
    format!(r"{IDENT}(?:{WS}*\.{WS}*{IDENT}){{0,3}}")
}

fn regex(pattern: &str) -> Option<Regex> {
    Regex::new(pattern).ok()
}

static IDENTS: LazyLock<Option<Regex>> = LazyLock::new(|| regex(IDENT));
static FROM_OR_JOIN: LazyLock<Option<Regex>> =
    LazyLock::new(|| regex(&format!(r"(?-u:\b)(?i-u:FROM|JOIN){WS}+({})", qualified())));
static CTE_NAME: LazyLock<Option<Regex>> = LazyLock::new(|| {
    regex(&format!(
        r"(?:(?-u:\b)(?i-u:WITH){WS}+(?:(?i-u:RECURSIVE){WS}+)?|,{WS}*)([A-Za-z_][A-Za-z0-9_]*){WS}+(?i-u:AS){WS}*\("
    ))
});
static NEXT_IN_LIST: LazyLock<Option<Regex>> = LazyLock::new(|| {
    regex(&format!(
        // Anchored where it is searched from: `^` would be the start of the whole query.
        r"{WS}*(?:(?:(?i-u:AS){WS}+)?({IDENT}))?{WS}*,{WS}*({})",
        qualified()
    ))
});
static LINE_COMMENT: LazyLock<Option<Regex>> = LazyLock::new(|| regex(r"--[^\n]*"));
static BLOCK_COMMENT: LazyLock<Option<Regex>> = LazyLock::new(|| regex(r"(?s)/\*.*?\*/"));
static TEMPLATE_TAG: LazyLock<Option<Regex>> = LazyLock::new(|| regex(r"\{\{[^}]*\}\}"));
static STRING_LITERAL: LazyLock<Option<Regex>> = LazyLock::new(|| regex(r"'(?:[^']|'')*'"));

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

fn is_not_an_alias(word: &str) -> bool {
    NOT_AN_ALIAS.contains(&unquote(word).to_lowercase().as_str())
}

/// Every match of `regex` in `text` replaced with `with`.
fn replace_all(regex: &LazyLock<Option<Regex>>, text: &str, with: &str) -> String {
    let Some(regex) = regex.as_ref() else {
        return text.to_string();
    };
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for found in regex.find_iter(text) {
        out.push_str(&text[at..found.start()]);
        out.push_str(with);
        at = found.end();
    }
    out.push_str(&text[at..]);
    out
}

/// A name without its quotes (`unquote`).
fn unquote(part: &str) -> String {
    let trimmed = js_trim(part);
    let quoted = trimmed.starts_with(['"', '`', '[']);
    if trimmed.chars().count() >= 2 && quoted {
        let mut chars = trimmed.chars();
        chars.next();
        chars.next_back();
        chars.as_str().to_string()
    } else {
        trimmed.to_string()
    }
}

fn cut(text: &str) -> String {
    clamp_utf16(text, MAX_BI_NAME_LENGTH).into_owned()
}

/// A table's name as written - `table`, `schema.table`, `database.schema.table`, quoted any way
/// SQL quotes it - with `defaults` for what it leaves out (`readQualifiedName`).
pub fn read_qualified_name(value: &str, defaults: &BiTableDefaults) -> Option<BiTableRef> {
    let idents = IDENTS.as_ref()?;
    let mut parts: Vec<String> = idents
        .find_iter(value)
        .map(|found| unquote(&value[found.range()]))
        .flat_map(|part| {
            if part.contains('.') {
                part.split('.').map(str::to_string).collect::<Vec<_>>()
            } else {
                vec![part]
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

/// The tables a query reads (`readSqlTables`): what follows each FROM and JOIN, and the tables of
/// a list after one, its comments, template tags and strings set aside and its CTEs left out.
pub fn read_sql_tables(sql: &str, defaults: &BiTableDefaults) -> Vec<BiTableRef> {
    let text = replace_all(&LINE_COMMENT, sql, " ");
    let text = replace_all(&BLOCK_COMMENT, &text, " ");
    let text = replace_all(&TEMPLATE_TAG, &text, " ");
    let text = replace_all(&STRING_LITERAL, &text, "''");
    let (Some(ctes_of), Some(from_or_join), Some(next_in_list)) = (
        CTE_NAME.as_ref(),
        FROM_OR_JOIN.as_ref(),
        NEXT_IN_LIST.as_ref(),
    ) else {
        return Vec::new();
    };
    let mut captures = ctes_of.create_captures();
    let mut ctes: HashSet<String> = HashSet::new();
    let mut at = 0;
    while at <= text.len() {
        ctes_of.search_captures(&Input::new(&text).range(at..), &mut captures);
        let Some(found) = captures.get_match() else {
            break;
        };
        if let Some(name) = captures.get_group(1) {
            ctes.insert(text[name.range()].to_lowercase());
        }
        at = if found.end() > found.start() {
            found.end()
        } else {
            found.end() + 1
        };
    }
    let mut tables: Vec<BiTableRef> = Vec::new();
    let mut keep = |name: &str| {
        if let Some(found) = read_qualified_name(name, defaults) {
            let is_cte = found.schema.is_none() && ctes.contains(&found.table.to_lowercase());
            if !is_cte {
                tables.push(found);
            }
        }
    };
    let mut from_captures = from_or_join.create_captures();
    let mut list_captures = next_in_list.create_captures();
    let mut at = 0;
    while at <= text.len() {
        from_or_join.search_captures(&Input::new(&text).range(at..), &mut from_captures);
        let Some(found) = from_captures.get_match() else {
            break;
        };
        if let Some(name) = from_captures.get_group(1) {
            keep(&text[name.range()]);
        }
        let mut rest = found.end();
        for _ in 0..50 {
            let input = Input::new(&text).range(rest..).anchored(Anchored::Yes);
            next_in_list.search_captures(&input, &mut list_captures);
            let Some(next) = list_captures.get_match() else {
                break;
            };
            let alias = list_captures.get_group(1).map(|span| &text[span.range()]);
            let Some(name) = list_captures.get_group(2).map(|span| &text[span.range()]) else {
                break;
            };
            if alias.is_some_and(is_not_an_alias) || is_not_an_alias(name) {
                break;
            }
            keep(name);
            rest = next.end();
        }
        at = if found.end() > found.start() {
            found.end()
        } else {
            found.end() + 1
        };
    }
    tables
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
    fn a_qualified_name_is_read_with_its_defaults() {
        let defaults = BiTableDefaults {
            database: Some("shop".to_string()),
            engine: Some("postgres".to_string()),
            ..BiTableDefaults::default()
        };
        let found = read_qualified_name(r#""Public"."Orders""#, &defaults);
        assert_eq!(
            found,
            Some(BiTableRef {
                database: Some("shop".to_string()),
                schema: Some("Public".to_string()),
                table: "Orders".to_string(),
                engine: Some("postgres".to_string()),
                host: None,
                is_database_exact: false,
                is_entity_set: false,
            })
        );
        let three = read_qualified_name("[warehouse].[dbo].[sales]", &BiTableDefaults::default());
        assert_eq!(
            three
                .as_ref()
                .map(|found| (found.database.as_deref(), found.is_database_exact)),
            Some((Some("warehouse"), true))
        );
        // A catalog before the database is let go; five parts are no name.
        assert_eq!(
            read_qualified_name("cat.db.s.t", &BiTableDefaults::default())
                .map(|found| bi_table_name(&found)),
            Some("db.s.t".to_string())
        );
        assert_eq!(read_qualified_name("", &BiTableDefaults::default()), None);
    }

    #[test]
    fn a_querys_tables_are_what_follows_from_and_join_its_ctes_and_comments_left_out() {
        let sql = r#"
            -- FROM ignored.comment
            WITH recent AS (SELECT * FROM raw.orders WHERE created > '2026-01-01 FROM nope')
            /* JOIN ignored.block */
            SELECT * FROM recent r
            JOIN public.customers c ON c.id = r.customer_id
            LEFT JOIN "analytics"."Refunds" f ON f.order_id = r.id
            WHERE r.id IN (SELECT id FROM public.extra e, public.more AS m WHERE 1 = 1)
              AND r.x IN (SELECT 1 FROM {{ template }} )
        "#;
        assert_eq!(
            names(&read_sql_tables(sql, &BiTableDefaults::default())),
            vec![
                "raw.orders",
                "public.customers",
                "analytics.Refunds",
                "public.extra",
                "public.more"
            ]
        );
        assert_eq!(
            names(&unique_tables(read_sql_tables(
                "select * from a.b join A.B on 1=1",
                &BiTableDefaults::default()
            ))),
            vec!["a.b"]
        );
    }

    #[test]
    fn a_query_is_read_with_javascripts_white_space_and_ascii_case_folding() {
        // Each answer is Node's: its `\s` holds U+FEFF and not U+0085, and its `/i` takes neither
        // the Kelvin sign for a `k` nor the long s for an `s`.
        let read = |sql: &str| names(&read_sql_tables(sql, &BiTableDefaults::default()));
        let none: Vec<String> = Vec::new();
        assert_eq!(read("SELECT * FROM \u{212A}elvin.t"), none);
        assert_eq!(read("SELECT * FROM \u{17F}chema.t"), none);
        assert_eq!(read("SELECT * FROM\u{FEFF}x.t"), vec!["x.t"]);
        assert_eq!(read("SELECT * FROM\u{85}x.t"), none);
        assert_eq!(
            read("SELECT * FROM a.b\u{FEFF},\u{FEFF}c.d"),
            vec!["a.b", "c.d"]
        );
        assert_eq!(read("SELECT * FROM a.b\u{85},\u{85}c.d"), vec!["a.b"]);
        assert_eq!(read("SELECT * FROM a.b \u{212A}, c.d"), vec!["a.b"]);
        assert_eq!(
            read("WITH \u{212A}x AS (SELECT 1) SELECT * FROM \u{212A}x"),
            none
        );
        // `a\u{17F}` is no AS, so x is no CTE.
        assert_eq!(
            read("with x a\u{17F} (select 1) select * from x"),
            vec!["x"]
        );
        assert_eq!(
            read("with x as (select 1) select * from x, y.z"),
            vec!["y.z"]
        );
        assert_eq!(read("SELECT * FROM a .\u{FEFF} b"), vec!["a.b"]);
        assert_eq!(
            read("select * fRoM a.b JoIn c.d on 1=1"),
            vec!["a.b", "c.d"]
        );
    }
}
