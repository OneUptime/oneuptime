//! Audited PostgreSQL lexical SQL scanner shared by read-only query guards
//! (`ee/Rust/ou-ee`'s admin query console and `ou-domain-platform`'s
//! `SqlQueryGuard`).
//!
//! Blanks or strips SQL comments and literals using PostgreSQL's exact lexical
//! rules so callers inspecting statements for stacked queries, host-access
//! functions, or transaction control cannot be desynchronized by:
//!
//! - PostgreSQL backslash escape strings (`E'\''`, `E'\\'`, and multiline
//!   string continuations separated by a newline or comment);
//! - Nested block comments (`/* outer /* inner */ */`);
//! - Inline block comments splitting tokens (`pg_read_file/*x*/(...)`,
//!   `COPY "User" TO /*x*/ '/etc/passwd'`);
//! - Dollar-quoted strings (`$$...$$`, `$tag$...$tag$`);
//! - MySQL conditional comments (`/*! ... */`) and unterminated tokens, which
//!   always fail closed.

/// How [`scan_postgres_sql`] emits SQL literals and quoted identifiers after
/// stripping comments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PgSqlLiteralHandling {
    /// Strip `--` and nested `/* ... */` comments, keeping all string literals,
    /// dollar-quoted strings, and quoted identifiers intact.
    Keep,
    /// Strip comments and blank single-quoted / dollar-quoted string literals,
    /// while preserving quoted identifiers (`"..."`, `` `...` ``) so callers can
    /// detect quoted function calls such as `"pg_read_file"(...)`.
    BlankStrings,
    /// Strip comments and blank every string literal, dollar-quoted string, and
    /// quoted identifier so only bare SQL tokens and punctuation remain.
    BlankAll,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EscapeContinuation {
    None,
    AfterEscapeString,
    ReadyAfterNewline,
}

/// Strips leading `--` line comments and nested `/* ... */` block comments from
/// `sql` without allocating.
pub fn strip_leading_sql_comments(sql: &str) -> &str {
    let mut rest = sql.trim();
    loop {
        let before = rest.len();
        if let Some(comment) = rest.strip_prefix("--") {
            rest = comment
                .find(['\n', '\r'])
                .map_or("", |end| &comment[end + 1..])
                .trim();
        }
        if rest.starts_with("/*") {
            let bytes = rest.as_bytes();
            let mut idx = 0usize;
            let mut depth = 0usize;
            while idx + 1 < bytes.len() {
                if bytes[idx] == b'/' && bytes[idx + 1] == b'*' {
                    depth += 1;
                    idx += 2;
                } else if bytes[idx] == b'*' && bytes[idx + 1] == b'/' {
                    depth = depth.saturating_sub(1);
                    idx += 2;
                    if depth == 0 {
                        rest = rest[idx..].trim();
                        break;
                    }
                } else {
                    idx += 1;
                }
            }
        }
        if rest.len() == before {
            return rest;
        }
    }
}

/// Returns the first SQL keyword of `sql` (upper-cased), skipping leading
/// comments and opening parentheses.
pub fn first_sql_keyword(sql: &str) -> String {
    strip_leading_sql_comments(sql)
        .trim_start_matches('(')
        .split(|c: char| c.is_whitespace() || c == '(' || c == ';')
        .next()
        .unwrap_or_default()
        .to_uppercase()
}

fn emit_range(chars: &[char], out: &mut String, start: usize, end: usize, blank: bool) -> usize {
    let clamped = end.min(chars.len());
    for &ch in &chars[start..clamped] {
        out.push(if blank { ' ' } else { ch });
    }
    clamped
}

fn is_pg_ident_char(ch: char) -> bool {
    !ch.is_ascii() || ch.is_ascii_alphanumeric() || matches!(ch, '_' | '$')
}

fn is_escape_string_prefix(chars: &[char], quote_index: usize) -> bool {
    quote_index > 0
        && matches!(chars[quote_index - 1], 'E' | 'e')
        && quote_index
            .checked_sub(2)
            .is_none_or(|prev| !is_pg_ident_char(chars[prev]))
}

fn is_unicode_ident_prefix(chars: &[char], quote_index: usize) -> bool {
    quote_index >= 2
        && chars[quote_index - 1] == '&'
        && matches!(chars[quote_index - 2], 'U' | 'u')
        && quote_index
            .checked_sub(3)
            .is_none_or(|prev| !is_pg_ident_char(chars[prev]))
}

fn scan_quoted(
    chars: &[char],
    out: &mut String,
    start: usize,
    quote: char,
    escape: bool,
    blank: bool,
) -> Result<usize, String> {
    let mut index = emit_range(chars, out, start, start + 1, blank);
    while index < chars.len() {
        if escape && chars[index] == '\\' {
            if index + 1 >= chars.len() {
                return Err("Unterminated quoted string in SQL statement.".to_string());
            }
            index = emit_range(chars, out, index, index + 2, blank);
        } else if chars[index] == quote && chars.get(index + 1) == Some(&quote) {
            index = emit_range(chars, out, index, index + 2, blank);
        } else if chars[index] == quote {
            return Ok(emit_range(chars, out, index, index + 1, blank));
        } else {
            index = emit_range(chars, out, index, index + 1, blank);
        }
    }
    Err("Unterminated quoted string in SQL statement.".to_string())
}

fn dollar_tag(chars: &[char], start: usize) -> Option<String> {
    let mut end = start + 1;
    // PostgreSQL scan.l: dolq_start [A-Za-z\200-\377_], dolq_cont [A-Za-z\200-\377_0-9].
    while end < chars.len()
        && (chars[end].is_ascii_alphanumeric() || chars[end] == '_' || !chars[end].is_ascii())
    {
        end += 1;
    }
    let tag_is_word = end == start + 1 || !chars[start + 1].is_ascii_digit();
    (chars.get(end) == Some(&'$') && tag_is_word).then(|| chars[start..=end].iter().collect())
}

/// Scans PostgreSQL `sql`, replacing `--` and nested `/* ... */` comments with
/// spaces and handling literals according to `handling`.
///
/// Fails closed on MySQL conditional comments (`/*! ... */`) and unterminated
/// block comments, quoted strings, quoted identifiers, or dollar-quoted strings.
pub fn scan_postgres_sql(sql: &str, handling: PgSqlLiteralHandling) -> Result<String, String> {
    let chars: Vec<char> = sql.chars().collect();
    let mut out = String::with_capacity(sql.len());
    let mut index = 0;
    let mut escape_cont = EscapeContinuation::None;
    while index < chars.len() {
        let current = chars[index];
        let next = chars.get(index + 1).copied();
        if current == '-' && next == Some('-') {
            let end = chars[index..]
                .iter()
                .position(|c| matches!(*c, '\n' | '\r'))
                .map_or(chars.len(), |at| index + at);
            index = emit_range(&chars, &mut out, index, end, true);
        } else if current == '/' && next == Some('*') {
            if chars.get(index + 2) == Some(&'!') {
                return Err("MySQL conditional comments (/*! ... */) are not allowed in read-only data source queries.".to_string());
            }
            let mut depth = 0usize;
            while index < chars.len() {
                if chars[index] == '/' && chars.get(index + 1) == Some(&'*') {
                    depth += 1;
                    index = emit_range(&chars, &mut out, index, index + 2, true);
                } else if chars[index] == '*' && chars.get(index + 1) == Some(&'/') {
                    depth = depth.saturating_sub(1);
                    index = emit_range(&chars, &mut out, index, index + 2, true);
                    if depth == 0 {
                        break;
                    }
                } else {
                    if matches!(chars[index], '\n' | '\r')
                        && escape_cont == EscapeContinuation::AfterEscapeString
                    {
                        escape_cont = EscapeContinuation::ReadyAfterNewline;
                    }
                    index = emit_range(&chars, &mut out, index, index + 1, true);
                }
            }
            if depth > 0 {
                return Err("Unterminated block comment in SQL statement.".to_string());
            }
        } else if matches!(current, '\'' | '"') {
            if current == '"' && is_unicode_ident_prefix(&chars, index) {
                return Err(
                    "PostgreSQL Unicode-escaped identifiers (U&\"...\") are not allowed in read-only SQL queries."
                        .to_string(),
                );
            }
            let is_escape = current == '\''
                && (escape_cont == EscapeContinuation::ReadyAfterNewline
                    || is_escape_string_prefix(&chars, index));
            let blank = match handling {
                PgSqlLiteralHandling::Keep => false,
                PgSqlLiteralHandling::BlankStrings => current == '\'',
                PgSqlLiteralHandling::BlankAll => true,
            };
            index = scan_quoted(&chars, &mut out, index, current, is_escape, blank)?;
            escape_cont = if is_escape {
                EscapeContinuation::AfterEscapeString
            } else {
                EscapeContinuation::None
            };
        } else if let Some(tag) = (current == '$')
            .then(|| dollar_tag(&chars, index))
            .flatten()
        {
            if index > 0 && is_pg_ident_char(chars[index - 1]) {
                return Err("Put a blank before a text between dollar signs ($$), and double quotes around a name with dollar signs.".to_string());
            }
            let tag_len = tag.chars().count();
            let body: String = chars[index + tag_len..].iter().collect();
            let Some(at) = body.find(&tag) else {
                return Err("Unterminated dollar-quoted string in SQL statement.".to_string());
            };
            let end = index + tag_len + body[..at].chars().count() + tag_len;
            let blank = !matches!(handling, PgSqlLiteralHandling::Keep);
            index = emit_range(&chars, &mut out, index, end, blank);
            escape_cont = EscapeContinuation::None;
        } else {
            if current.is_whitespace() {
                if matches!(current, '\n' | '\r')
                    && escape_cont == EscapeContinuation::AfterEscapeString
                {
                    escape_cont = EscapeContinuation::ReadyAfterNewline;
                }
            } else {
                escape_cont = EscapeContinuation::None;
            }
            out.push(current);
            index += 1;
        }
    }
    Ok(out)
}

/// Strips SQL comments and blanks every string literal, dollar-quoted string,
/// and quoted identifier (`PgSqlLiteralHandling::BlankAll`).
pub fn strip_postgres_literals_and_comments(sql: &str) -> Result<String, String> {
    scan_postgres_sql(sql, PgSqlLiteralHandling::BlankAll)
}

/// Strips SQL comments while preserving all string literals and quoted
/// identifiers (`PgSqlLiteralHandling::Keep`).
pub fn strip_postgres_comments_keeping_literals(sql: &str) -> Result<String, String> {
    scan_postgres_sql(sql, PgSqlLiteralHandling::Keep)
}

/// Strips SQL comments and blanks single-quoted / dollar-quoted string literals
/// while keeping quoted identifiers intact (`PgSqlLiteralHandling::BlankStrings`).
pub fn strip_postgres_comments_and_string_literals(sql: &str) -> Result<String, String> {
    scan_postgres_sql(sql, PgSqlLiteralHandling::BlankStrings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_leading_comments_and_first_keyword_handle_nested_block_comments() {
        assert_eq!(first_sql_keyword("  -- lead\n  select 1"), "SELECT");
        assert_eq!(
            first_sql_keyword(
                "/* outer /* inner */ still outer */ (WITH cte AS (SELECT 1) SELECT * FROM cte)"
            ),
            "WITH"
        );
        assert_eq!(
            strip_leading_sql_comments("/* unterminated comment SELECT 1"),
            "/* unterminated comment SELECT 1"
        );
    }

    #[test]
    fn escape_string_backslash_and_multiline_continuation_prevent_parser_desync(
    ) -> Result<(), String> {
        // In PostgreSQL, E'\'' is a closed 1-char string literal containing `'`.
        // A naive scanner that ignores backslash escapes misparses `E'\'` as closed
        // and treats the second `'` as opening a string that hides `; COMMIT; ...`.
        // Our scanner MUST expose `; COMMIT; DROP TABLE users;`!
        let escaped_quote_attack = r"SELECT E'\''; COMMIT; DROP TABLE users; -- '";
        let stripped = strip_postgres_literals_and_comments(escaped_quote_attack)?;
        assert!(
            stripped.contains(';') && stripped.contains("COMMIT"),
            "E'\\'' breakout must expose stacked statement: {stripped}"
        );

        // Without a closing quote after `\'`, the escape string is unterminated -> Err.
        assert!(strip_postgres_literals_and_comments(r"SELECT E'\'; COMMIT;").is_err());

        // Escaped backslash E'\\' also closes the string so the stacked statement is exposed!
        let escaped_backslash_attack = r"SELECT E'\\'; COMMIT; DROP TABLE users";
        let stripped = strip_postgres_literals_and_comments(escaped_backslash_attack)?;
        assert!(stripped.contains(';') && stripped.contains("COMMIT"));

        // Multiline continuation after E'...' separated by newline or comment preserves
        // escape semantics on the continued chunk so stacked statements are exposed.
        let multiline_attack = "SELECT E'a'\n'\\''; COMMIT; -- '";
        let stripped = strip_postgres_literals_and_comments(multiline_attack)?;
        assert!(stripped.contains(';') && stripped.contains("COMMIT"));
        let multiline_comment_attack = "SELECT E'a'/* line1\nline2 */'\\'; COMMIT;";
        assert!(strip_postgres_literals_and_comments(multiline_comment_attack).is_err());

        // Trailing bare backslash before EOF fails closed as unterminated.
        assert!(strip_postgres_literals_and_comments(r"SELECT E'abc\").is_err());

        // Identifier ending in E (e.g. DATE'2026-01-01') is NOT an E'...' escape string.
        let date_literal = r"SELECT DATE'2026-01-01\'; DROP TABLE users";
        let stripped = strip_postgres_literals_and_comments(date_literal)?;
        assert!(stripped.contains("DROP TABLE"));
        Ok(())
    }

    #[test]
    fn nested_block_comments_conditional_comments_and_dollar_quotes_are_handled(
    ) -> Result<(), String> {
        // Nested block comments collapse to spaces so inline comment evasion is defeated.
        let nested = "SELECT /* outer /* inner */ */ pg_read_file/*x*/('/etc/passwd')";
        let kept = strip_postgres_comments_keeping_literals(nested)?;
        assert!(kept.contains("pg_read_file"));
        assert!(kept.contains("'/etc/passwd'"));
        assert!(!kept.contains("/*"));

        // Unterminated nested block comment fails closed.
        assert!(strip_postgres_literals_and_comments("SELECT /* outer /* inner */ 1").is_err());

        // MySQL conditional comment fails closed.
        assert!(strip_postgres_literals_and_comments("SELECT /*!50000 1 */").is_err());

        // Dollar-quoted strings blank cleanly, while positional $1 params stay intact.
        let dollar = "SELECT $1, $$a;b$$, $tag$COMMIT; DROP TABLE x;$tag$";
        let stripped = strip_postgres_literals_and_comments(dollar)?;
        assert!(stripped.contains("$1"));
        assert!(!stripped.contains(';'));
        assert!(!stripped.contains("COMMIT"));
        assert!(strip_postgres_literals_and_comments("SELECT $tag$unterminated").is_err());

        // A comment ends with its line, whichever character that ends with.
        for comment in ["SELECT 1 -- a\n+ b", "SELECT 1 -- a\r+ b"] {
            let stripped = strip_postgres_literals_and_comments(comment)?;
            assert!(stripped.contains("+ b") && !stripped.contains('a'));
        }
        assert_eq!(first_sql_keyword("-- a\rSELECT 1"), "SELECT");

        // After a name or a number the dollar sign may be a part of it.
        for unclear in [
            "SELECT a$$b$$",
            "SELECT 1$$b$$",
            "SELECT \u{e9}$$b$$",
            "SELECT \u{a0}$$b$$",
        ] {
            assert!(
                strip_postgres_literals_and_comments(unclear).is_err(),
                "{unclear}"
            );
        }

        // BlankStrings blanks single quotes while keeping double-quoted identifiers.
        let quoted_ident = r#"SELECT "pg_read_file"('/etc/passwd'), 'pg_read_file()'"#;
        let blank_strings = strip_postgres_comments_and_string_literals(quoted_ident)?;
        assert!(blank_strings.contains(r#""pg_read_file""#));
        assert!(!blank_strings.contains("/etc/passwd"));
        assert!(!blank_strings.contains("pg_read_file()"));

        // Unicode-escaped identifiers (U&"...") fail closed across all handling modes.
        for unicode_ident in [
            r#"SELECT U&"pg_read_\0066ile"('/etc/passwd')"#,
            r#"SELECT u&"\0064blink_exec"('host=127.0.0.1', 'SELECT 1')"#,
        ] {
            assert!(
                strip_postgres_literals_and_comments(unicode_ident).is_err(),
                "{unicode_ident}"
            );
            assert!(
                strip_postgres_comments_and_string_literals(unicode_ident).is_err(),
                "{unicode_ident}"
            );
        }
        Ok(())
    }

    #[test]
    fn non_ascii_dollar_quote_tags_prevent_parser_desync() -> Result<(), String> {
        for smuggled in [
            "SELECT $é$'$é$; DROP TABLE users; -- '",
            "SELECT $α1$'$α1$; COMMIT; DELETE FROM users -- '",
            "SELECT $tag_日本語$'$tag_日本語$; INSERT INTO users VALUES (1) -- '",
            "SELECT $§$'$§$; DROP TABLE users -- '",
        ] {
            let stripped = strip_postgres_literals_and_comments(smuggled)?;
            assert!(
                stripped.contains(';'),
                "non-ASCII dollar-quote tag must expose stacked semicolon: {smuggled} -> {stripped}"
            );
        }

        // Quoted host-access function call after a non-ASCII dollar-quoted single quote is exposed.
        let host_call = r#"SELECT $é$'$é$, "pg_read_file"('/etc/passwd') -- '"#;
        let blank_strings = strip_postgres_comments_and_string_literals(host_call)?;
        assert!(
            blank_strings.contains(r#""pg_read_file""#),
            "{blank_strings}"
        );

        // Benign non-ASCII dollar-quoted literals blank cleanly without leaking inner semicolons.
        for benign in [
            "SELECT $é$a;b$é$",
            "SELECT $α1$COMMIT; DROP TABLE x;$α1$",
            "SELECT $§$hello;world$§$",
        ] {
            let stripped = strip_postgres_literals_and_comments(benign)?;
            assert!(!stripped.contains(';'), "{benign} -> {stripped}");
        }

        // Unterminated non-ASCII dollar quotes and adjacent identifiers fail closed.
        for invalid in [
            "SELECT $é$unterminated",
            "SELECT $§$unterminated",
            "SELECT a$é$x$é$",
            "SELECT 1$é$x$é$",
        ] {
            assert!(
                strip_postgres_literals_and_comments(invalid).is_err(),
                "{invalid}"
            );
        }

        // Positional parameters beginning with an ASCII digit are never dollar-quote tags.
        let param = strip_postgres_literals_and_comments("SELECT $1 + $2")?;
        assert!(param.contains("$1") && param.contains("$2"), "{param}");

        // R5-AUTH-001: backtick is an operator in PostgreSQL, NEVER a quote delimiter,
        // so `/*`*/` must still be stripped as a block comment and never desync scanning.
        let backtick_attack =
            "DROP OPERATOR IF EXISTS ` (int, int); /*`*/ DO $$ BEGIN PERFORM 1; END $$;";
        let kept = strip_postgres_comments_keeping_literals(backtick_attack)?;
        assert!(
            !kept.contains("/*") && kept.contains("DO $$"),
            "backtick must not protect block comment from stripping: {kept}"
        );
        Ok(())
    }
}
