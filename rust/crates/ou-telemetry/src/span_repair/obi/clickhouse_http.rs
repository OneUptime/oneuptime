//! ClickHouse over its HTTP interface (Node's `ObiClickHouseHttpSpan.ts`). OBI reads HTTP and not
//! what it carries, so a call to ClickHouse is a bare `POST /`. Its clients put an INSERT, and
//! any statement they send with GET, into the address:
//!
//! ```text
//! query_id=1472…&async_insert=1&database=oneuptime&query=INSERT+INTO+LogItemV3+FORMAT
//! ```
//!
//! Such a span gets what OpenTelemetry has for a call to a database, and is named like one:
//! `INSERT LogItemV3`. Many other services take a parameter `query`, so a span is ClickHouse's only
//! when a parameter that nobody else reads stands beside it, and the statement starts as one of
//! ClickHouse's does. A health check has no statement, and stays an HTTP call.

use super::said;
use crate::otlp_codec::SpanItemV3;
use crate::pipelines::trim_js;
use std::borrow::Cow;
use std::collections::BTreeMap;

/// The parameters that only ClickHouse's HTTP interface reads, and the settings that its clients
/// put beside them. A name that another service could read (`user`, `compress`) is none of them.
const OWN_PARAMETERS: &[&str] = &[
    "database",
    "query_id",
    "default_format",
    "session_id",
    "session_timeout",
    "session_check",
    "wait_end_of_query",
    "buffer_size",
    "max_result_rows",
    "max_result_bytes",
    "result_overflow_mode",
    "async_insert",
    "wait_for_async_insert",
    "wait_for_async_insert_timeout",
    "async_insert_deduplicate",
    "insert_deduplicate",
    "insert_deduplication_token",
    "insert_quorum",
    "send_progress_in_http_headers",
    "http_headers_progress_interval_ms",
    "enable_http_compression",
    "http_zlib_compression_level",
    "output_format_json_quote_64bit_integers",
    "date_time_input_format",
    "date_time_output_format",
    "input_format_skip_unknown_fields",
    "max_execution_time",
    "max_block_size",
    "max_insert_block_size",
    "max_memory_usage",
    "quota_key",
    "log_comment",
];

/// The words that a statement of ClickHouse's starts with.
const STATEMENTS: &[&str] = &[
    "SELECT", "WITH", "INSERT", "CREATE", "ALTER", "DROP", "UNDROP", "DETACH", "ATTACH",
    "TRUNCATE", "RENAME", "EXCHANGE", "OPTIMIZE", "DELETE", "UPDATE", "SHOW", "DESCRIBE", "DESC",
    "EXPLAIN", "EXISTS", "CHECK", "KILL", "SYSTEM", "SET", "USE", "GRANT", "REVOKE", "BACKUP",
    "RESTORE", "WATCH", "MOVE",
];

/// A call of ClickHouse's HTTP interface.
struct Call {
    statement: String,
    /// The first word of the statement: `INSERT`.
    operation: &'static str,
    table: Option<String>,
    database: Option<String>,
}

/// Names a client's span of OBI's by its statement, when it is a call to ClickHouse, and writes
/// what the Databases pages and the service map read. What OBI wrote of the request stays.
/// `false`: it is no such call.
pub(super) fn read_span(row: &mut SpanItemV3) -> bool {
    let Some(call) = read_call(&row.attributes) else {
        return false;
    };
    row.name = Some(match &call.table {
        Some(table) => format!("{} {table}", call.operation),
        None => call.operation.to_string(),
    });
    let written = [
        ("db.system.name", Some("clickhouse".to_string())),
        ("db.namespace", call.database),
        ("db.query.text", Some(call.statement)),
        ("db.operation.name", Some(call.operation.to_string())),
        ("db.collection.name", call.table),
    ];
    for (key, value) in written {
        if let Some(value) = value {
            row.attributes.insert(key.to_string(), value);
        }
    }
    true
}

fn read_call(attributes: &BTreeMap<String, String>) -> Option<Call> {
    let is_known = ["db.system.name", "db.system", "messaging.system"]
        .iter()
        .any(|key| said(attributes, key).is_some());
    let method = said(attributes, "http.request.method");
    if !matches!(method, Some("GET" | "POST")) || is_known {
        return None;
    }
    let query = said(attributes, "url.query").or_else(|| {
        let (_, query) = said(attributes, "url.full")?.split_once('?')?;
        query.split('#').next()
    })?;

    let mut is_clickhouses = false;
    let (mut statement, mut database) = (None, None);
    let query = query.strip_prefix('?').unwrap_or(query);
    for parameter in query.split('&').filter(|parameter| !parameter.is_empty()) {
        let (name, value) = match parameter.split_once('=') {
            Some((name, value)) => (decoded(name), Some(value)),
            None => (decoded(parameter), None),
        };
        if name == "query" {
            statement = statement.or(value);
        } else if OWN_PARAMETERS.contains(&name.as_ref()) {
            is_clickhouses = true;
            if name == "database" {
                database = database.or(value);
            }
        }
    }
    let statement = decoded(statement.filter(|_| is_clickhouses)?);
    let (operation, table) = read_statement(&statement)?;
    let database = database
        .map(decoded)
        .filter(|name| !trim_js(name).is_empty());
    Some(Call {
        operation,
        table,
        database: database.map(Cow::into_owned),
        statement: statement.into_owned(),
    })
}

/// A part of an address as a form writes it: `+` is a space and `%XX` a byte of UTF-8. OBI cuts a
/// long address, so what cannot be read stays as it was written.
fn decoded(text: &str) -> Cow<'_, str> {
    if !text.contains(['+', '%']) {
        return Cow::Borrowed(text);
    }
    let bytes = text.as_bytes();
    let mut decoded = String::with_capacity(text.len());
    let mut plain = 0;
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'+' {
            decoded.push_str(&text[plain..at]);
            decoded.push(' ');
            at += 1;
            plain = at;
        } else if escaped_byte(&bytes[at..]).is_some() {
            decoded.push_str(&text[plain..at]);
            let mut run = Vec::new();
            while let Some(byte) = escaped_byte(&bytes[at..]) {
                run.push(byte);
                at += 3;
            }
            plain = at;
            push_run(&mut decoded, &run, &text[at - 3 * run.len()..at]);
        } else {
            at += 1;
        }
    }
    decoded.push_str(&text[plain..]);
    Cow::Owned(decoded)
}

/// The byte that `text` starts with, written as `%XX`.
fn escaped_byte(text: &[u8]) -> Option<u8> {
    let [b'%', high, low, ..] = text else {
        return None;
    };
    let digit = |byte: u8| char::from(byte).to_digit(16);
    u8::try_from(digit(*high)? * 16 + digit(*low)?).ok()
}

/// Adds the characters of a run of bytes. A byte that is of none stays as it was `written`.
fn push_run(decoded: &mut String, run: &[u8], written: &str) {
    let mut at = 0;
    for chunk in run.utf8_chunks() {
        decoded.push_str(chunk.valid());
        at += chunk.valid().len();
        let left = at + chunk.invalid().len();
        decoded.push_str(&written[3 * at..3 * left]);
        at = left;
    }
}

/// The first word of a statement and the table that it names, when it starts as one of
/// ClickHouse's.
fn read_statement(text: &str) -> Option<(&'static str, Option<String>)> {
    let mut tokens = Tokens { text, at: 0 };
    let mut first = tokens.next()?;
    while first == Token::Symbol('(') {
        first = tokens.next()?;
    }
    let Token::Word(word) = first else {
        return None;
    };
    let operation = STATEMENTS
        .iter()
        .copied()
        .find(|known| word.eq_ignore_ascii_case(known))?;
    let table = match operation {
        "INSERT" => insert_table(&mut tokens),
        // Elsewhere a FROM names something else: SHOW TABLES FROM <database>.
        "SELECT" | "WITH" | "DELETE" => from_table(&mut tokens),
        _ => None,
    };
    Some((operation, table))
}

/// `INSERT INTO [TABLE] <table>`. `INSERT INTO FUNCTION …` names none.
fn insert_table(tokens: &mut Tokens<'_>) -> Option<String> {
    tokens.next().filter(|token| token.is_keyword("INTO"))?;
    let mut token = tokens.next()?;
    if token.is_keyword("TABLE") {
        token = tokens.next()?;
    }
    if token.is_keyword("FUNCTION") {
        return None;
    }
    table_name(tokens, token, false)
}

/// The table after the first `FROM` that is in no parentheses.
fn from_table(tokens: &mut Tokens<'_>) -> Option<String> {
    let mut depth = 0_usize;
    while let Some(token) = tokens.next() {
        match &token {
            Token::Symbol('(') => depth += 1,
            Token::Symbol(')') => depth = depth.saturating_sub(1),
            _ if depth == 0 && token.is_keyword("FROM") => {
                let first = tokens.next()?;
                return table_name(tokens, first, true);
            }
            _ => {}
        }
    }
    None
}

/// A table's name, without its quotes: `oneuptime.LogItemV3`. A subquery and a parameter are none,
/// and where a function can stand, neither is a name with a parenthesis after it.
fn table_name(tokens: &mut Tokens<'_>, first: Token<'_>, or_function: bool) -> Option<String> {
    let mut name = first.into_name()?;
    let mut next = tokens.next();
    while next == Some(Token::Symbol('.')) {
        name.push('.');
        name.push_str(&tokens.next()?.into_name()?);
        next = tokens.next();
    }
    let is_function = or_function && next == Some(Token::Symbol('('));
    Some(name).filter(|name| !is_function && !trim_js(name).is_empty())
}

#[derive(Debug, PartialEq, Eq)]
enum Token<'a> {
    Word(&'a str),
    /// A name in quotes, without them.
    Quoted(String),
    /// A text in quotes.
    Text,
    Symbol(char),
}

impl Token<'_> {
    fn is_keyword(&self, keyword: &str) -> bool {
        matches!(self, Self::Word(word) if word.eq_ignore_ascii_case(keyword))
    }

    fn into_name(self) -> Option<String> {
        match self {
            Self::Word(word) => Some(word.to_string()),
            Self::Quoted(name) => Some(name),
            Self::Text | Self::Symbol(_) => None,
        }
    }
}

/// Reads a statement forward, one token at a time, and passes over white space and comments.
struct Tokens<'a> {
    text: &'a str,
    at: usize,
}

impl<'a> Iterator for Tokens<'a> {
    type Item = Token<'a>;

    fn next(&mut self) -> Option<Token<'a>> {
        self.skip_space_and_comments();
        let rest = &self.text[self.at..];
        let first = rest.chars().next()?;
        if is_word_character(first) {
            let length = rest.find(|c| !is_word_character(c)).unwrap_or(rest.len());
            self.at += length;
            return Some(Token::Word(&rest[..length]));
        }
        self.at += first.len_utf8();
        Some(match first {
            '`' | '"' => Token::Quoted(self.quoted(first)),
            '\'' => {
                self.quoted(first);
                Token::Text
            }
            _ => Token::Symbol(first),
        })
    }
}

impl Tokens<'_> {
    /// The text up to the next `quote`, or to the end when there is none. A doubled quote or a
    /// backslash before one makes it a part of the text.
    fn quoted(&mut self, quote: char) -> String {
        let mut name = String::new();
        let mut characters = self.text[self.at..].char_indices().peekable();
        while let Some((at, character)) = characters.next() {
            let is_doubled = |next: Option<&(usize, char)>| next.is_some_and(|(_, c)| *c == quote);
            if character == '\\' && characters.peek().is_some() {
                name.extend(characters.next().map(|(_, escaped)| escaped));
            } else if character == quote && !is_doubled(characters.peek()) {
                self.at += at + quote.len_utf8();
                return name;
            } else {
                if character == quote {
                    characters.next();
                }
                name.push(character);
            }
        }
        self.at = self.text.len();
        name
    }

    fn skip_space_and_comments(&mut self) {
        loop {
            let rest = &self.text[self.at..];
            let space = rest
                .find(|c| !matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{b}' | '\u{c}'))
                .unwrap_or(rest.len());
            let rest = &rest[space..];
            self.at += space;
            let comment = if rest.starts_with("--") || rest.starts_with('#') {
                rest.find('\n').map(|end| end + 1)
            } else if let Some(inside) = rest.strip_prefix("/*") {
                inside.find("*/").map(|end| end + 4)
            } else {
                return;
            };
            self.at += comment.unwrap_or(rest.len());
        }
    }
}

fn is_word_character(character: char) -> bool {
    character.is_ascii_alphanumeric() || matches!(character, '_' | '$') || !character.is_ascii()
}
