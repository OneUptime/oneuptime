//! The TS probe's static check of a SQL Query step's query (`SqlQueryValidator` in
//! `SqlMonitor.ts`): a second line of defence behind the read-only transaction the query
//! runs in and the monitoring login's own grants. It reads the query once, in time in line
//! with its length.

use crate::monitors::sql::is_js_space;

/// The words a read-only query may start with: what PostgreSQL can run inside a cursor.
const ALLOWED_FIRST_TOKENS: [&str; 4] = ["select", "with", "values", "table"];

/// Words that may appear nowhere in the query, outside comments and quotes: writes, DDL,
/// procedure or dynamic execution, transaction control, file output, a second statement.
const FORBIDDEN_WORDS: [&str; 38] = [
    "insert",
    "update",
    "delete",
    "merge",
    "truncate",
    "drop",
    "alter",
    "create",
    "rename",
    "grant",
    "revoke",
    "call",
    "exec",
    "execute",
    "do",
    "copy",
    "set",
    "begin",
    "commit",
    "rollback",
    "savepoint",
    "prepare",
    "deallocate",
    "lock",
    "unlock",
    "vacuum",
    "reindex",
    "cluster",
    "checkpoint",
    "backup",
    "restore",
    "dbcc",
    "shutdown",
    "reconfigure",
    "waitfor",
    "into",
    "outfile",
    "dumpfile",
];

/// Remote and external data-source access (looked for after [`FORBIDDEN_WORDS`]).
const REMOTE_ACCESS_WORDS: [&str; 4] = ["openquery", "openrowset", "opendatasource", "openxml"];

/// Why the TS probe refused to run `query`, or `None` when it passes the static checks
/// (`SqlQueryValidator.getRejectionReason`).
pub(crate) fn rejection_reason(query: &str) -> Option<String> {
    if js_trim(query).is_empty() {
        return Some("SQL query is empty.".to_string());
    }
    let stripped = match scan_and_strip(query) {
        Ok(stripped) => stripped,
        Err(reason) => return Some(reason.to_string()),
    };
    // A single trailing terminator is fine.
    let query = js_trim(without_trailing_statement_terminators(js_trim(&stripped)));
    if query.is_empty() {
        return Some("SQL query is empty.".to_string());
    }
    if query.contains(';') {
        return Some(
            "Multiple SQL statements are not allowed. Provide a single read-only query."
                .to_string(),
        );
    }
    let first_token = query
        .chars()
        .take_while(char::is_ascii_alphabetic)
        .collect::<String>()
        .to_ascii_lowercase();
    if !ALLOWED_FIRST_TOKENS.contains(&first_token.as_str()) {
        return Some(
            "Only read-only queries are allowed (must start with SELECT, WITH, VALUES, or TABLE)."
                .to_string(),
        );
    }
    forbidden_word(query).map(|word| {
        format!(
            "Disallowed SQL keyword \"{word}\". Writes, DDL, stored-procedure or dynamic \
             execution, remote/file access, and additional statements are not permitted \
             \u{2014} provide a single read-only query."
        )
    })
}

/// The first forbidden construct of the query, as written: a forbidden word, else a remote
/// access word, else a SQL Server system or extended procedure (`sp_…`, `xp_…`). Words are
/// JavaScript's: runs of ASCII letters, digits and `_`.
fn forbidden_word(query: &str) -> Option<&str> {
    let words = || {
        query
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .filter(|word| !word.is_empty())
    };
    let is_one_of =
        |list: &[&str], word: &str| list.iter().any(|name| name.eq_ignore_ascii_case(word));
    words()
        .find(|word| is_one_of(&FORBIDDEN_WORDS, word))
        .or_else(|| words().find(|word| is_one_of(&REMOTE_ACCESS_WORDS, word)))
        .or_else(|| {
            words().find(|word| {
                word.len() > 3
                    && (word[..3].eq_ignore_ascii_case("xp_")
                        || word[..3].eq_ignore_ascii_case("sp_"))
            })
        })
}

/// Blanks comments, string literals and quoted identifiers in one pass, refusing what
/// engines read differently (`SqlQueryValidator.scanAndStrip`).
fn scan_and_strip(query: &str) -> Result<String, &'static str> {
    if query.contains("\\'") || query.contains("\\\"") {
        return Err(
            "Backslash-escaped quotes are not allowed in read-only SQL queries. Use \
                    doubled quotes ('') instead.",
        );
    }
    let bytes = query.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let next = bytes.get(i + 1).copied();
        match bytes[i] {
            // Line comment: -- … up to the line's end.
            b'-' if next == Some(b'-') => {
                out.push(b' ');
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            // Block comment: /* … */, but no MySQL conditional comment and no nesting.
            b'/' if next == Some(b'*') => {
                if bytes.get(i + 2) == Some(&b'!') {
                    return Err(
                        "MySQL conditional comments (/*! ... */) are not allowed in \
                                read-only SQL queries.",
                    );
                }
                out.push(b' ');
                i += 2;
                loop {
                    match (bytes.get(i), bytes.get(i + 1)) {
                        (Some(b'/'), Some(b'*')) => {
                            return Err("Nested block comments are not allowed in read-only \
                                        SQL queries.");
                        }
                        (Some(b'*'), Some(b'/')) => {
                            i += 2;
                            break;
                        }
                        (Some(_), _) => i += 1,
                        (None, _) => return Err("Unterminated SQL block comment is not allowed."),
                    }
                }
            }
            quote @ (b'\'' | b'"' | b'`') => {
                out.extend_from_slice(&[quote, quote]);
                i = skip_quoted(bytes, i + 1, quote).ok_or(if quote == b'\'' {
                    "Unterminated SQL string literal is not allowed."
                } else {
                    "Unterminated SQL quoted identifier is not allowed."
                })?;
            }
            other => {
                out.push(other);
                i += 1;
            }
        }
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// The position after the quote closing a quoted run whose content starts at `from` (a
/// doubled quote is part of it), or `None` when it is never closed.
fn skip_quoted(bytes: &[u8], mut from: usize, quote: u8) -> Option<usize> {
    while from < bytes.len() {
        if bytes[from] == quote {
            if bytes.get(from + 1) == Some(&quote) {
                from += 2;
                continue;
            }
            return Some(from + 1);
        }
        from += 1;
    }
    None
}

/// `withoutTrailingStatementTerminators`: the query without the `;`s (and the white space
/// after them) it ends with.
pub(crate) fn without_trailing_statement_terminators(query: &str) -> &str {
    let trimmed = query.trim_end_matches(is_js_space);
    if trimmed.ends_with(';') {
        trimmed.trim_end_matches(';')
    } else {
        query
    }
}

/// JavaScript's `String.prototype.trim`.
pub(crate) fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_space)
}

/// The query as the engines run it: without its trailing terminators, trimmed.
pub(crate) fn runnable_query(query: &str) -> &str {
    js_trim(without_trailing_statement_terminators(query))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disallowed(word: &str) -> Option<String> {
        Some(format!(
            "Disallowed SQL keyword \"{word}\". Writes, DDL, stored-procedure or dynamic \
             execution, remote/file access, and additional statements are not permitted \
             \u{2014} provide a single read-only query."
        ))
    }

    #[test]
    fn read_only_queries_pass() {
        for query in [
            "SELECT 1",
            "  select count(*) from orders;  ",
            "WITH t AS (SELECT 1) SELECT * FROM t",
            "values (1), (2)",
            "TABLE users",
            "select created_at, updated_at, delete_flag from t -- delete everything\n",
            "select 'drop table x; --' as s, \"weird;name\", `x``y` from t /* insert */",
            "select replace(name, 'a', 'b') from t",
            "select 1;;;",
            "select 'it''s'",
        ] {
            assert_eq!(rejection_reason(query), None, "{query}");
        }
    }

    #[test]
    fn empty_and_stacked_queries_are_refused() {
        assert_eq!(
            rejection_reason(""),
            Some("SQL query is empty.".to_string())
        );
        assert_eq!(
            rejection_reason(" \u{feff}\n"),
            Some("SQL query is empty.".to_string())
        );
        assert_eq!(
            rejection_reason("-- just a comment"),
            Some("SQL query is empty.".to_string())
        );
        assert_eq!(
            rejection_reason(";"),
            Some("SQL query is empty.".to_string())
        );
        assert_eq!(
            rejection_reason("select 1; select 2"),
            Some(
                "Multiple SQL statements are not allowed. Provide a single read-only query."
                    .to_string()
            )
        );
        assert_eq!(
            rejection_reason("select 1; ;"),
            Some(
                "Multiple SQL statements are not allowed. Provide a single read-only query."
                    .to_string()
            )
        );
    }

    #[test]
    fn queries_must_start_with_a_read_only_word() {
        let refusal = Some(
            "Only read-only queries are allowed (must start with SELECT, WITH, VALUES, or TABLE)."
                .to_string(),
        );
        for query in ["show tables", "(select 1)", "selectx 1", "1"] {
            assert_eq!(rejection_reason(query), refusal, "{query}");
        }
    }

    #[test]
    fn forbidden_constructs_are_named_as_written() {
        assert_eq!(
            rejection_reason("select 1 EXEC xp_cmdshell 'dir'"),
            disallowed("EXEC")
        );
        assert_eq!(
            rejection_reason("select * INTO OUTFILE '/tmp/x' from t"),
            disallowed("INTO")
        );
        assert_eq!(
            rejection_reason("select * from openrowset('x')"),
            disallowed("openrowset")
        );
        assert_eq!(
            rejection_reason("select * from OpenXml(@d)"),
            disallowed("OpenXml")
        );
        assert_eq!(
            rejection_reason("select sp_who2 from t"),
            disallowed("sp_who2")
        );
        assert_eq!(
            rejection_reason("select a from t where XP_x = 1"),
            disallowed("XP_x")
        );
        // Neither `sp_` alone nor a word that merely contains one is a procedure.
        assert_eq!(rejection_reason("select sp_ from a_sp_who"), None);
        // JavaScript's words are ASCII ones: `\u{e9}` ends a word.
        assert_eq!(
            rejection_reason("select n\u{e9}insert from t"),
            disallowed("insert")
        );
    }

    #[test]
    fn constructs_engines_read_differently_are_refused() {
        let backslash = "Backslash-escaped quotes are not allowed in read-only SQL queries. Use \
                         doubled quotes ('') instead.";
        let unquoted = "Unterminated SQL quoted identifier is not allowed.";
        for (query, reason) in [
            (r"select 'a\'b'", backslash),
            (r#"select "a\"b""#, backslash),
            (
                "select /*! 1 */",
                "MySQL conditional comments (/*! ... */) are not allowed in read-only SQL queries.",
            ),
            (
                "select /* a /* b */ */ 1",
                "Nested block comments are not allowed in read-only SQL queries.",
            ),
            (
                "select 1 /* open",
                "Unterminated SQL block comment is not allowed.",
            ),
            (
                "select 'open",
                "Unterminated SQL string literal is not allowed.",
            ),
            ("select \"open", unquoted),
            ("select `open", unquoted),
        ] {
            assert_eq!(rejection_reason(query), Some(reason.to_string()), "{query}");
        }
        // A lone slash or dash is plain text.
        assert_eq!(rejection_reason("select 4 / 2 - 1"), None);
        // A forbidden word is reported before an earlier remote-access one.
        assert_eq!(
            rejection_reason("select * from openquery(x) into y"),
            disallowed("into")
        );
    }

    #[test]
    fn trailing_terminators_go_and_the_rest_stays() {
        assert_eq!(
            without_trailing_statement_terminators("select 1;; \n"),
            "select 1"
        );
        assert_eq!(
            without_trailing_statement_terminators("select 1 "),
            "select 1 "
        );
        assert_eq!(without_trailing_statement_terminators("a; ;"), "a; ");
        assert_eq!(runnable_query("  select 1 ;  "), "select 1");
        assert_eq!(js_trim("\u{a0} x \u{feff}"), "x");
    }
}
