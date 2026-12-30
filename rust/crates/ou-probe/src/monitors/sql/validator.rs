//! The TS probe's static check of a SQL Query step's query (`SqlQueryValidator` in
//! `SqlMonitor.ts`), by the rules of the database it goes to. PostgreSQL and MySQL themselves see
//! to it that a query is one statement and only reads, and this says why one is refused. SQL
//! Server has no session that only reads: there this check, the transaction that is always rolled
//! back and the monitoring login's own grants are what keeps to it.

use crate::monitors::sql::{is_js_space, SqlDatabaseType};
use ou_database_agent::statements::{
    ascii_words, beyond_one_select, find_forbidden_sql_function,
    strip_sql_comments_and_literals_for_dialect,
    strip_sql_comments_and_string_literals_for_dialect, SqlReadOnlyDialect,
};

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

const MULTIPLE_STATEMENTS: &str =
    "Multiple SQL statements are not allowed. Provide a single read-only query.";

/// Why `query` does not run on `engine`, or `None` when it passes the static checks
/// (`SqlQueryValidator.getRejectionReason`).
pub(crate) fn rejection_reason(query: &str, engine: SqlDatabaseType) -> Option<String> {
    let dialect = match engine {
        SqlDatabaseType::PostgreSql => SqlReadOnlyDialect::Postgres,
        SqlDatabaseType::MySql => SqlReadOnlyDialect::MySql,
        SqlDatabaseType::MicrosoftSqlServer => SqlReadOnlyDialect::MsSql,
    };
    let stripped = match strip_sql_comments_and_literals_for_dialect(query, dialect) {
        Ok(stripped) => stripped,
        Err(reason) => return Some(reason),
    };
    let with_idents = match strip_sql_comments_and_string_literals_for_dialect(query, dialect) {
        Ok(with_idents) => with_idents,
        Err(reason) => return Some(reason),
    };
    // A single trailing terminator is fine.
    let query = js_trim(without_trailing_statement_terminators(js_trim(&stripped)));
    if query.is_empty() {
        return Some("SQL query is empty.".to_string());
    }
    if query.contains(';') {
        return Some(MULTIPLE_STATEMENTS.to_string());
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
    let word = forbidden_word(query)
        .or_else(|| beyond_one_select(query, dialect))
        .or_else(|| find_forbidden_sql_function(&with_idents))?;
    if word.eq_ignore_ascii_case("select") {
        return Some(MULTIPLE_STATEMENTS.to_string());
    }
    Some(format!(
        "Disallowed SQL keyword \"{word}\". Writes, DDL, stored-procedure or dynamic \
         execution, remote/file access, and additional statements are not permitted \
         \u{2014} provide a single read-only query."
    ))
}

/// The first forbidden construct of the query, as written: a forbidden word, else a remote
/// access word, else a SQL Server system or extended procedure (`sp_…`, `xp_…`).
fn forbidden_word(query: &str) -> Option<&str> {
    let words = ascii_words(query);
    let words = || words.iter().map(|(_, word)| *word);
    let is_one_of =
        |list: &[&str], word: &str| list.iter().any(|name| name.eq_ignore_ascii_case(word));
    words()
        .find(|word| is_one_of(&FORBIDDEN_WORDS, word))
        .or_else(|| words().find(|word| is_one_of(&REMOTE_ACCESS_WORDS, word)))
        .or_else(|| {
            words().find(|word| {
                let start = word.get(..3).filter(|start| start.len() < word.len());
                start.is_some_and(|start| is_one_of(&["xp_", "sp_"], start))
            })
        })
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
    ou_config::js::trim(text)
}

/// The query as the engines run it: without its trailing terminators, trimmed.
pub(crate) fn runnable_query(query: &str) -> &str {
    js_trim(without_trailing_statement_terminators(query))
}

/// Texts with comments, quoted parts and numbers: each as it is written, what is left of it, and
/// the number that SQL Server answers (none: it refuses it).
#[cfg(test)]
pub(crate) const READ_AS_SQL_SERVER: [(&str, &str, Option<i64>); 20] = [
    ("SELECT 5 -- 3", "SELECT 5  ", Some(5)),
    ("SELECT 5--3\n+ 1", "SELECT 5 \n+ 1", Some(6)),
    ("SELECT 5 -- 3\r+ 1", "SELECT 5  \r+ 1", Some(6)),
    ("SELECT 5 -- 3\r\n+ 1", "SELECT 5  \r\n+ 1", Some(6)),
    ("SELECT 5 -- 3\u{85}+ 1", "SELECT 5  ", Some(5)),
    ("SELECT 5 -- 3\u{2028}+ 1", "SELECT 5  ", Some(5)),
    ("SELECT 5 /* 3 -- */ + 1", "SELECT 5   + 1", Some(6)),
    ("SELECT LEN('-- it''s [ /*')", "SELECT LEN('')", Some(12)),
    (
        "SELECT [a'-- b] FROM (SELECT 5 AS [a'-- b]) AS t",
        "SELECT [] FROM (SELECT 5 AS []) AS t",
        Some(5),
    ),
    (
        "SELECT [a]]b] FROM (SELECT 5 AS [a]]b]) AS t",
        "SELECT [] FROM (SELECT 5 AS []) AS t",
        Some(5),
    ),
    (
        "SELECT \"a'-- b\" FROM (SELECT 5 AS \"a'-- b\") AS t",
        "SELECT \"\" FROM (SELECT 5 AS \"\") AS t",
        Some(5),
    ),
    ("SELECT 5AS a", "SELECT 5 AS a", Some(5)),
    ("SELECT 5AS a$ -- 3\n+ 1", "SELECT 5 AS a$  \n+ 1", None),
    (
        "SELECT CAST($-5 + 5e1 AS INT) -- 3",
        "SELECT CAST($-5 + 5e1 AS INT)  ",
        Some(45),
    ),
    ("SELECT 5 AS a5e-- 3", "SELECT 5 AS a5e ", Some(5)),
    (
        "SELECT CAST(5.e0AS INT)",
        "SELECT CAST(5.e0 AS INT)",
        Some(5),
    ),
    (
        "SELECT CAST(.5e1AS INT)",
        "SELECT CAST(.5e1 AS INT)",
        Some(5),
    ),
    (
        "SELECT CAST(0x5 AS INT)",
        "SELECT CAST(0x5 AS INT)",
        Some(5),
    ),
    ("SELECT CAST(0x5AS INT)", "SELECT CAST(0x5A S INT)", None),
    (
        "SELECT t1.a5 FROM (SELECT 5 AS a5) AS t1",
        "SELECT t1.a5 FROM (SELECT 5 AS a5) AS t1",
        Some(5),
    ),
];

#[cfg(test)]
mod tests {
    use super::*;
    use SqlDatabaseType::{MicrosoftSqlServer, MySql, PostgreSql};

    const ENGINES: [SqlDatabaseType; 3] = [PostgreSql, MySql, MicrosoftSqlServer];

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
            "select created_at, updated_at, delete_flag from t -- delete everything\n",
            "select 'drop table x; --' as s, \"weird;name\", `x``y` from t /* insert */",
            "select replace(name, 'a', 'b') from t",
            "select 1;;;",
            "select 'it''s'",
            "select a from t union all select b from (select 1 as b) as u",
            // A lone slash or dash is plain text.
            "select 4 / 2 - 1",
        ] {
            for engine in ENGINES {
                assert_eq!(rejection_reason(query, engine), None, "{engine:?}: {query}");
            }
        }
        // SQL Server knows no such queries.
        for query in ["values (1), (2)", "TABLE users"] {
            for engine in [PostgreSql, MySql] {
                assert_eq!(rejection_reason(query, engine), None, "{engine:?}: {query}");
            }
        }
        // What one of them alone reads as quoted, or as a comment.
        for (query, engine) in [
            ("select $$drop; it's$$, $a$ $$ $a$ from t", PostgreSql),
            ("select a # b from t -- drop\r", PostgreSql),
            ("select a from t # drop; it's", MySql),
            ("select a--1 from t", MySql),
            ("select [drop], [it's; ]]] from t", MicrosoftSqlServer),
            (
                "select a from t option (use hint ('x'))",
                MicrosoftSqlServer,
            ),
        ] {
            assert_eq!(rejection_reason(query, engine), None, "{engine:?}: {query}");
        }
    }

    #[test]
    fn empty_and_stacked_queries_are_refused() {
        for (query, reason) in [
            ("", "SQL query is empty."),
            (" \u{feff}\n", "SQL query is empty."),
            ("-- just a comment", "SQL query is empty."),
            (";", "SQL query is empty."),
            ("select 1; select 2", MULTIPLE_STATEMENTS),
            ("select 1; ;", MULTIPLE_STATEMENTS),
        ] {
            for engine in ENGINES {
                let refusal = rejection_reason(query, engine);
                assert_eq!(refusal.as_deref(), Some(reason), "{engine:?}: {query}");
            }
        }
    }

    #[test]
    fn queries_must_start_with_a_read_only_word() {
        let refusal = Some(
            "Only read-only queries are allowed (must start with SELECT, WITH, VALUES, or TABLE)."
                .to_string(),
        );
        for query in ["show tables", "(select 1)", "selectx 1", "1"] {
            for engine in ENGINES {
                assert_eq!(rejection_reason(query, engine), refusal, "{query}");
            }
        }
    }

    #[test]
    fn forbidden_constructs_are_named_as_written() {
        for (query, word) in [
            ("select 1 EXEC xp_cmdshell 'dir'", "EXEC"),
            ("select * INTO OUTFILE '/tmp/x' from t", "INTO"),
            ("select * from openrowset('x')", "openrowset"),
            ("select * from OpenXml(@d)", "OpenXml"),
            ("select sp_who2 from t", "sp_who2"),
            ("select a from t where XP_x = 1", "XP_x"),
            // JavaScript's words are ASCII ones: `\u{e9}` ends a word.
            ("select n\u{e9}insert from t", "insert"),
            // A forbidden word is reported before an earlier remote-access one.
            ("select * from openquery(x) into y", "into"),
        ] {
            for engine in ENGINES {
                assert_eq!(rejection_reason(query, engine), disallowed(word), "{query}");
            }
        }
        // Neither `sp_` alone nor a word that merely contains one is a procedure.
        for engine in ENGINES {
            assert_eq!(rejection_reason("select sp_ from a_sp_who", engine), None);
        }
    }

    /// SQL Server needs no semicolon between two statements. In the others such a word may be a
    /// name, and they themselves take one statement alone.
    #[test]
    fn a_query_of_sql_server_is_one_select() {
        let multiple = Some(MULTIPLE_STATEMENTS.to_string());
        for (query, refusal) in [
            ("select 1 as a select 2", multiple.clone()),
            (
                "with t as (select 1 as a) select a from t select 2",
                multiple,
            ),
            ("select a from t Print 'a'", disallowed("Print")),
            ("select open from t", disallowed("open")),
            (
                "select next value for numbers",
                disallowed("next value for"),
            ),
            ("values (1), (2)", disallowed("values")),
            ("TABLE users", disallowed("TABLE")),
        ] {
            assert_eq!(
                rejection_reason(query, MicrosoftSqlServer),
                refusal,
                "{query}"
            );
            assert_eq!(rejection_reason(query, MySql), None, "{query}");
        }
    }

    #[test]
    fn comments_and_quoted_text_are_read_as_sql_server_reads_them() {
        for (query, left, _) in READ_AS_SQL_SERVER {
            let read =
                strip_sql_comments_and_literals_for_dialect(query, SqlReadOnlyDialect::MsSql);
            assert_eq!(read.as_deref().ok(), Some(left), "{query:?}");
        }
    }

    /// The sentences are those of a data check, which reads a query by the same rules.
    #[test]
    fn constructs_engines_read_differently_are_refused() {
        for (query, reason) in [
            (r"select 'a\'b'", "not with a backslash"),
            (r#"select "a\"b""#, "not with a backslash"),
            ("select /*! 1 */", "begins with /*!"),
            ("select /* a /* b */ */ 1", "the comment inside a comment"),
            ("select 1 /* open", "a comment that does not end"),
            ("select 'open", "a quote, a square bracket"),
            ("select \"open", "a quote, a square bracket"),
            ("select `open", "a quote, a square bracket"),
            ("select 1\0", "zero character"),
        ] {
            for engine in ENGINES {
                let refusal = rejection_reason(query, engine).unwrap_or_default();
                assert!(refusal.contains(reason), "{engine:?}: {query}: {refusal}");
            }
        }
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
