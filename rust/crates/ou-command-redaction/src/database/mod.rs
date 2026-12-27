//! Node's `DatabaseQueryRedactor` (packages/Common/Utils/AiRemediation/Resource/
//! DatabaseQueryRedactor.ts): the `db` program's hook, which runs before the generic rules. Every
//! string and number literal in the query text a `db` command printed becomes `?`, the way
//! pg_stat_statements and performance_schema digests print statements, and the credentials and
//! row data only database output carries are masked: a quoted password after PASSWORD or
//! IDENTIFIED BY / AS, the arguments of a Redis AUTH (and HELLO ... AUTH, MIGRATE ... AUTH /
//! AUTH2), the value after requirepass / masterauth / primaryauth, an ACL SETUSER password, a
//! credential setting listed as name/value, the values of Redis commands that write data and the
//! row bytes SHOW ENGINE INNODB STATUS dumps.
//!
//! Text is read as JavaScript reads it, as UTF-16 code units, so every index and length is
//! Node's: the 40 units read back for a literal's prefix, and the lone surrogate `JSON.parse`
//! makes of `"\ud800"`, which `JSON.stringify` writes back as that escape. White space is
//! ECMAScript's (`\s`, `trim`: U+FEFF is white space, U+0085 is not), `\b` and the `i` flag are
//! ASCII-only as in a regular expression without the `u` flag, and `.` stops at the four line
//! terminators. Each of Node's regular expressions is a scanner that finds the match its
//! backtracking engine finds, in time linear in the text.
//!
//! Over-masking is accepted; under-masking is not. Total: empty text gives empty text, and output
//! that could not be normalized would be withheld rather than passed on unnormalized.

mod json_and_redis;
mod plain_text;

pub use json_and_redis::*;
pub use plain_text::*;

use crate::OutputRedaction;

/// What a string or number literal becomes (inside its quotes for a string).
pub const DATABASE_LITERAL_PLACEHOLDER: &str = "?";

/// What a credential becomes; the same marker the generic rules write.
pub const DATABASE_REDACTED_MARKER: &str = "[redacted]";

/// The whole output, when it could not be normalized safely.
pub const DATABASE_UNREDACTABLE_OUTPUT: &str =
    "[redacted: the database output could not be normalized, so it is withheld]";

/// Words that start a statement.
pub(super) const STATEMENT_KEYWORDS: &[&str] = &[
    "SELECT",
    "INSERT",
    "UPDATE",
    "DELETE",
    "WITH",
    "MERGE",
    "UPSERT",
    "REPLACE",
    "CALL",
    "EXEC",
    "EXECUTE",
    "EXPLAIN",
    "SET",
    "SHOW",
    "CREATE",
    "ALTER",
    "DROP",
    "TRUNCATE",
    "GRANT",
    "REVOKE",
    "COPY",
    "VALUES",
    "BEGIN",
    "COMMIT",
    "ROLLBACK",
    "DECLARE",
    "FETCH",
    "PREPARE",
    "DEALLOCATE",
    "DO",
    "LOCK",
    "VACUUM",
    "ANALYZE",
    "ANALYSE",
    "REINDEX",
    "REFRESH",
    "NOTIFY",
    "OPTIMIZE",
    "KILL",
    "FLUSH",
    "RENAME",
    "HANDLER",
    "LOAD",
];

/// Words a line (or a field) that continues a statement starts with.
pub(super) const CONTINUATION_KEYWORDS: &[&str] = &[
    "FROM",
    "WHERE",
    "AND",
    "OR",
    "NOT",
    "JOIN",
    "INNER",
    "LEFT",
    "RIGHT",
    "FULL",
    "CROSS",
    "NATURAL",
    "OUTER",
    "ON",
    "GROUP",
    "ORDER",
    "HAVING",
    "LIMIT",
    "OFFSET",
    "UNION",
    "INTERSECT",
    "EXCEPT",
    "RETURNING",
    "VALUES",
    "SET",
    "WHEN",
    "THEN",
    "ELSE",
    "CASE",
    "INTO",
    "USING",
    "WINDOW",
    "FETCH",
    "FOR",
    "LATERAL",
];

/// Words after which a double-quoted word can only be a name. `AS` and `BY` are left out on
/// purpose: in IDENTIFIED WITH plugin AS "hash" and IDENTIFIED BY "password" the word is a MySQL
/// string.
pub(super) const IDENTIFIER_CONTEXT_KEYWORDS: &[&str] = &[
    "FROM",
    "JOIN",
    "INTO",
    "UPDATE",
    "TABLE",
    "INDEX",
    "VIEW",
    "ON",
    "EXISTS",
    "ONLY",
    "SCHEMA",
    "SEQUENCE",
    "TRIGGER",
    "FUNCTION",
    "PROCEDURE",
    "TYPE",
    "COLUMN",
    "CONSTRAINT",
    "REFERENCES",
    "DATABASE",
    "EXTENSION",
];

/// JSON keys whose string value is statement text (compared lowercase).
pub(super) const QUERY_KEYS: &[&str] = &[
    "query",
    "queries",
    "info",
    "sql",
    "sql_text",
    "sqltext",
    "digest_text",
    "query_text",
    "querytext",
    "query_sample_text",
    "sample_query",
    "example_query",
    "normalized_query",
    "statement",
    "stmt",
    "current_query",
    "last_query",
    "last_statement",
];

/// Redis commands whose arguments after the key are data: only the command and the key stay.
pub(super) const REDIS_DATA_WRITE_COMMANDS: &[&str] = &[
    "set",
    "setex",
    "psetex",
    "setnx",
    "getset",
    "getex",
    "append",
    "setrange",
    "mset",
    "msetnx",
    "hset",
    "hmset",
    "hsetnx",
    "lpush",
    "rpush",
    "lpushx",
    "rpushx",
    "lset",
    "linsert",
    "lrem",
    "sadd",
    "srem",
    "sismember",
    "smismember",
    "zadd",
    "zrem",
    "zincrby",
    "xadd",
    "geoadd",
    "pfadd",
    "publish",
    "spublish",
    "eval",
    "evalsha",
    "eval_ro",
    "evalsha_ro",
    "fcall",
    "fcall_ro",
    "restore",
    "json.set",
    // Later commands that carry values (or members) after the key.
    "hsetex",
    "smove",
    "lpos",
    "zscore",
    "zmscore",
    "zrank",
    "zrevrank",
    "json.mset",
    "json.merge",
    "json.arrappend",
    "json.arrinsert",
    "json.arrindex",
    "json.strappend",
    "bf.add",
    "bf.madd",
    "bf.exists",
    "bf.mexists",
    "bf.insert",
    "cf.add",
    "cf.addnx",
    "cf.exists",
    "cf.insert",
];

/// `CREDENTIAL_SETTING_NAME_REGEX` (`/pass|pwd|secret|token|credential|masterauth|primaryauth|
/// auth$/i`): a setting name whose value is a credential holds one of these (Valkey names
/// masterauth primaryauth), or ends with "auth".
pub(super) const CREDENTIAL_SETTING_NAME_PARTS: &[&str] = &[
    "pass",
    "pwd",
    "secret",
    "token",
    "credential",
    "masterauth",
    "primaryauth",
];

/// The Redis / Valkey settings whose value is a password.
pub(super) const REDIS_CREDENTIAL_SETTINGS: &[&str] = &["requirepass", "masterauth", "primaryauth"];

/// `REDIS_SECRET_PARAMETER_REGEX`: a CONFIG SET parameter whose value is (or may be) a
/// credential holds one of these, compared lowercase.
pub(super) const REDIS_SECRET_PARAMETER_PARTS: &[&str] =
    &["pass", "auth", "secret", "token", "key", "cred", "user"];

/// The keys `JSON_CREDENTIAL_SETTING_REGEX` reads a setting's name under, in its order.
pub(super) const JSON_SETTING_NAME_KEYS: &[&str] = &[
    "name",
    "variable_name",
    "parameter",
    "param",
    "key",
    "setting_name",
];

pub(super) const TAB: u16 = 0x09;
pub(super) const LF: u16 = 0x0A;
pub(super) const CR: u16 = 0x0D;
pub(super) const SPACE: u16 = 0x20;
pub(super) const DQUOTE: u16 = 0x22;
pub(super) const DOLLAR: u16 = 0x24;
pub(super) const SQUOTE: u16 = 0x27;
pub(super) const LPAREN: u16 = 0x28;
pub(super) const RPAREN: u16 = 0x29;
pub(super) const COMMA: u16 = 0x2C;
pub(super) const DOT: u16 = 0x2E;
pub(super) const SLASH: u16 = 0x2F;
pub(super) const COLON: u16 = 0x3A;
pub(super) const EQUALS: u16 = 0x3D;
pub(super) const LBRACKET: u16 = 0x5B;
pub(super) const BACKSLASH: u16 = 0x5C;
pub(super) const RBRACKET: u16 = 0x5D;
pub(super) const UNDERSCORE: u16 = 0x5F;
pub(super) const BACKTICK: u16 = 0x60;

// ---- Text as JavaScript reads it ------------------------------------------------------------

pub(super) fn units_of(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// `text.charAt(index)`: `None` past the end.
pub(super) fn at(text: &[u16], index: usize) -> Option<u16> {
    text.get(index).copied()
}

/// `text.charAt(index - 1)`: `None` at the start.
pub(super) fn before(text: &[u16], index: usize) -> Option<u16> {
    index.checked_sub(1).and_then(|previous| at(text, previous))
}

/// `text.slice(start, end)`, clamped to the text as JavaScript clamps it.
pub(super) fn part(text: &[u16], start: usize, end: usize) -> &[u16] {
    let end = end.min(text.len());
    text.get(start.min(end)..end).unwrap_or_default()
}

pub(super) fn push_str(out: &mut Vec<u16>, text: &str) {
    out.extend(text.encode_utf16());
}

pub(super) fn starts_with_ascii(text: &[u16], ascii: &str) -> bool {
    text.len() >= ascii.len()
        && text
            .iter()
            .zip(ascii.bytes())
            .all(|(&unit, byte)| unit == u16::from(byte))
}

pub(super) fn eq_ascii(text: &[u16], ascii: &str) -> bool {
    text.len() == ascii.len() && starts_with_ascii(text, ascii)
}

pub(super) fn ends_with_ascii(text: &[u16], ascii: &str) -> bool {
    text.len() >= ascii.len()
        && starts_with_ascii(part(text, text.len() - ascii.len(), text.len()), ascii)
}

/// `text.startsWith(ascii, index)`.
pub(super) fn starts_at(text: &[u16], index: usize, ascii: &str) -> bool {
    starts_with_ascii(part(text, index, text.len()), ascii)
}

/// Where `word` ends when it stands at `index`, letters compared as the `i` flag compares them
/// without the `u` flag: ASCII letters only (no `ſ` for `s`, no Kelvin sign for `k`).
pub(super) fn match_ci(text: &[u16], index: usize, word: &str) -> Option<usize> {
    let end = index.checked_add(word.len())?;
    let candidate = text.get(index..end)?;
    candidate
        .iter()
        .zip(word.bytes())
        .all(|(&unit, byte)| u8::try_from(unit).is_ok_and(|unit| unit.eq_ignore_ascii_case(&byte)))
        .then_some(end)
}

/// `text.indexOf(unit, from)`.
pub(super) fn find_unit(text: &[u16], from: usize, unit: u16) -> Option<usize> {
    text.get(from..)?
        .iter()
        .position(|&candidate| candidate == unit)
        .map(|offset| from + offset)
}

/// `text.indexOf(needle, from)`. Linear for every needle searched here: each starts with a unit
/// it holds nowhere else but at its end (`$tag$`, `*/`, `; hex `), so a comparison never reads
/// past the next place a match could start.
pub(super) fn find_units(text: &[u16], from: usize, needle: &[u16]) -> Option<usize> {
    let (&first, rest) = needle.split_first()?;
    let mut start = from;
    while let Some(candidate) = find_unit(text, start, first) {
        if rest
            .iter()
            .enumerate()
            .all(|(offset, &unit)| at(text, candidate + 1 + offset) == Some(unit))
        {
            return Some(candidate);
        }
        start = candidate + 1;
    }
    None
}

pub(super) fn find_ascii(text: &[u16], from: usize, needle: &str) -> Option<usize> {
    find_units(text, from, &units_of(needle))
}

/// ECMAScript's white space and line terminators: what `\s` matches and `trim` takes off.
pub(super) fn is_js_space(unit: u16) -> bool {
    ou_config::js::is_whitespace_utf16(unit)
}

/// What `.` never matches.
pub(super) fn is_line_terminator(unit: u16) -> bool {
    matches!(unit, LF | CR | 0x2028 | 0x2029)
}

pub(super) fn is_ascii_letter(unit: u16) -> bool {
    matches!(unit, 0x41..=0x5A | 0x61..=0x7A)
}

pub(super) fn is_ascii_digit(unit: u16) -> bool {
    matches!(unit, 0x30..=0x39)
}

pub(super) fn is_ascii_alphanumeric(unit: u16) -> bool {
    is_ascii_letter(unit) || is_ascii_digit(unit)
}

/// `\w` without the `u` flag, what `\b` reads.
pub(super) fn is_regex_word(unit: u16) -> bool {
    is_ascii_alphanumeric(unit) || unit == UNDERSCORE
}

/// `isWordChar`: a letter of a name, ASCII word characters and any non-ASCII unit.
pub(super) fn is_word_char(unit: Option<u16>) -> bool {
    unit.is_some_and(|unit| unit > 127 || is_regex_word(unit) || unit == DOLLAR)
}

/// `isWordStart`.
pub(super) fn is_word_start(unit: Option<u16>) -> bool {
    unit.is_some_and(|unit| unit > 127 || is_ascii_letter(unit) || unit == UNDERSCORE)
}

pub(super) fn is_digit(unit: Option<u16>) -> bool {
    unit.is_some_and(is_ascii_digit)
}

pub(super) fn is_quote(unit: Option<u16>) -> bool {
    matches!(unit, Some(SQUOTE | DQUOTE))
}

/// `\b` before a word character at `index`.
pub(super) fn starts_word(text: &[u16], index: usize) -> bool {
    !before(text, index).is_some_and(is_regex_word)
}

pub(super) fn skip_while(text: &[u16], from: usize, keep: impl Fn(u16) -> bool) -> usize {
    let mut index = from;
    while at(text, index).is_some_and(&keep) {
        index += 1;
    }
    index
}

/// `\s*`.
pub(super) fn skip_js_space(text: &[u16], from: usize) -> usize {
    skip_while(text, from, is_js_space)
}

/// `[ \t]*`.
pub(super) fn skip_space_tab(text: &[u16], from: usize) -> usize {
    skip_while(text, from, |unit| unit == SPACE || unit == TAB)
}

/// `String.prototype.trimEnd`.
pub(super) fn trim_end(text: &[u16]) -> &[u16] {
    let mut end = text.len();
    while end > 0 && before(text, end).is_some_and(is_js_space) {
        end -= 1;
    }
    part(text, 0, end)
}

/// Already masked (by an earlier pass or an earlier run): kept, and not counted again.
pub(super) fn is_placeholder(content: &[u16]) -> bool {
    eq_ascii(content, DATABASE_LITERAL_PLACEHOLDER) || eq_ascii(content, DATABASE_REDACTED_MARKER)
}

/// `toUpperCase` (a lone surrogate, which no keyword holds, reads as U+FFFD).
pub(super) fn upper_case(text: &[u16]) -> String {
    String::from_utf16_lossy(text).to_uppercase()
}

/// `toLowerCase`, compared only against ASCII words (a lone surrogate reads as U+FFFD).
pub(super) fn lower_case(text: &[u16]) -> String {
    String::from_utf16_lossy(text).to_lowercase()
}

/// Does `haystack`, read with ASCII letters lowercased, hold `needle` (lowercase ASCII)?
pub(super) fn contains_ascii_ci(haystack: &[u16], needle: &str) -> bool {
    let needle = needle.as_bytes();
    if needle.is_empty() {
        return true;
    }
    haystack.len() >= needle.len()
        && haystack.windows(needle.len()).any(|window| {
            window.iter().zip(needle).all(|(&unit, &byte)| {
                u8::try_from(unit).is_ok_and(|unit| unit.to_ascii_lowercase() == byte)
            })
        })
}

// ---- Literals and statements -----------------------------------------------------------------

/// Where the single-quoted literal opening at `start` ends: after its closing quote, or the end
/// of the text when it never closes. A doubled '' and a backslash both escape. When a closing
/// quote is glued to a word (`'a\' , 'secret'` read the MySQL way ends right before "secret"),
/// the backslash was a PostgreSQL literal one, so the literal runs on to the next quote that ends
/// a word: the longer reading, which masks both.
pub(super) fn scan_single_quoted(text: &[u16], start: usize) -> usize {
    let mut index = start + 1;
    while let Some(unit) = at(text, index) {
        if unit == BACKSLASH && index + 1 < text.len() {
            index += 2;
            continue;
        }
        if unit == SQUOTE {
            if at(text, index + 1) == Some(SQUOTE) {
                index += 2;
                continue;
            }
            if is_word_char(at(text, index + 1)) {
                index += 1;
                continue;
            }
            return index + 1;
        }
        index += 1;
    }
    text.len()
}

/// Where a double-quoted (or backtick-quoted) word opening at `start` ends: a doubled quote
/// escapes, and so does a backslash inside double quotes.
pub(super) fn scan_quoted(text: &[u16], start: usize, quote: u16) -> usize {
    let mut index = start + 1;
    while let Some(unit) = at(text, index) {
        if unit == BACKSLASH && quote == DQUOTE && index + 1 < text.len() {
            index += 2;
            continue;
        }
        if unit == quote {
            if at(text, index + 1) == Some(quote) {
                index += 2;
                continue;
            }
            return index + 1;
        }
        index += 1;
    }
    text.len()
}

/// Did the quoted run from `start` to `end` close with `quote`?
pub(super) fn is_closed(text: &[u16], start: usize, end: usize, quote: u16) -> bool {
    end.saturating_sub(start) >= 2 && before(text, end) == Some(quote)
}

/// The last word already written (uppercased) and the last non-space unit.
pub(super) fn last_word_of(out: &[u16]) -> (String, Option<u16>) {
    let end = trim_end(out).len();
    let last = before(out, end);
    let mut begin = end;
    while begin > 0 && is_word_char(before(out, begin)) {
        begin -= 1;
    }
    (upper_case(part(out, begin, end)), last)
}

/// Can the double-quoted word ending at `end` only be a name?
pub(super) fn is_identifier_position(out: &[u16], text: &[u16], end: usize) -> bool {
    if at(text, end) == Some(DOT) {
        return true;
    }
    let (word, last) = last_word_of(out);
    last == Some(DOT) || IDENTIFIER_CONTEXT_KEYWORDS.contains(&word.as_str())
}

/// `DOLLAR_TAG_REGEX` (`/\$(?:[A-Za-z_][A-Za-z0-9_]*)?\$/y`): where the tag at `index` ends.
pub(super) fn dollar_tag_end(text: &[u16], index: usize) -> Option<usize> {
    if at(text, index) != Some(DOLLAR) {
        return None;
    }
    let mut end = index + 1;
    if at(text, end).is_some_and(|unit| is_ascii_letter(unit) || unit == UNDERSCORE) {
        end = skip_while(text, end + 1, is_regex_word);
    }
    (at(text, end) == Some(DOLLAR)).then_some(end + 1)
}

/// `(?:[eE][+-]?[0-9]+)?` from `index`.
pub(super) fn exponent_end(text: &[u16], index: usize) -> usize {
    if matches!(at(text, index), Some(0x45 | 0x65)) {
        let mut digits = index + 1;
        if matches!(at(text, digits), Some(0x2B | 0x2D)) {
            digits += 1;
        }
        if is_digit(at(text, digits)) {
            return skip_while(text, digits, is_ascii_digit);
        }
    }
    index
}

/// `NUMBER_REGEX` at `index`: `0[xX][0-9A-Fa-f]+`, else `[0-9]+(?:\.[0-9]*)?` and an exponent,
/// else `\.[0-9]+` and an exponent.
pub(super) fn number_end(text: &[u16], index: usize) -> Option<usize> {
    if at(text, index) == Some(0x30) && matches!(at(text, index + 1), Some(0x58 | 0x78)) {
        let end = skip_while(text, index + 2, |unit| {
            is_ascii_digit(unit) || matches!(unit, 0x41..=0x46 | 0x61..=0x66)
        });
        if end > index + 2 {
            return Some(end);
        }
    }
    if is_digit(at(text, index)) {
        let mut end = skip_while(text, index, is_ascii_digit);
        if at(text, end) == Some(DOT) {
            end = skip_while(text, end + 1, is_ascii_digit);
        }
        return Some(exponent_end(text, end));
    }
    if at(text, index) == Some(DOT) && is_digit(at(text, index + 1)) {
        let end = skip_while(text, index + 1, is_ascii_digit);
        return Some(exponent_end(text, end));
    }
    None
}

pub(super) struct Lexed {
    pub(super) out: Vec<u16>,
    pub(super) count: usize,
    /// Where the statement stopped in the text (its length when it ran to the end).
    pub(super) end: usize,
}

/// Normalize the statement starting at `start`. With `stop_at_column` (plain text output) it
/// stops at a tab or " | " outside quotes: the next column of a table, not more of the statement.
pub(super) fn lex_statement(text: &[u16], start: usize, stop_at_column: bool) -> Lexed {
    let mut out: Vec<u16> = Vec::new();
    let mut count = 0;
    let mut index = start;

    while let Some(unit) = at(text, index) {
        if stop_at_column && (unit == TAB || (unit == SPACE && starts_at(text, index, " | "))) {
            break;
        }

        if unit == SQUOTE {
            let end = scan_single_quoted(text, index);
            if is_closed(text, index, end, SQUOTE) && is_placeholder(part(text, index + 1, end - 1))
            {
                out.extend_from_slice(part(text, index, end));
            } else {
                push_str(&mut out, "'?'");
                count += 1;
            }
            index = end;
            continue;
        }

        if unit == DQUOTE {
            let end = scan_quoted(text, index, DQUOTE);
            if is_closed(text, index, end, DQUOTE)
                && (is_placeholder(part(text, index + 1, end - 1))
                    || is_identifier_position(&out, text, end))
            {
                out.extend_from_slice(part(text, index, end));
            } else {
                push_str(&mut out, "\"?\"");
                count += 1;
            }
            index = end;
            continue;
        }

        if unit == BACKTICK {
            let end = scan_quoted(text, index, BACKTICK);
            out.extend_from_slice(part(text, index, end));
            index = end;
            continue;
        }

        if unit == DOLLAR {
            if let Some(tag_end) = dollar_tag_end(text, index) {
                let tag = part(text, index, tag_end);
                let close = find_units(text, tag_end, tag);
                match close {
                    Some(close) if is_placeholder(part(text, tag_end, close)) => {
                        out.extend_from_slice(part(text, index, close + tag.len()));
                    }
                    _ => {
                        out.extend_from_slice(tag);
                        push_str(&mut out, DATABASE_LITERAL_PLACEHOLDER);
                        if close.is_some() {
                            out.extend_from_slice(tag);
                        }
                        count += 1;
                    }
                }
                index = close.map_or(text.len(), |close| close + tag.len());
                continue;
            }

            // $1: a bind parameter, kept whole.
            let end = skip_while(text, index + 1, is_ascii_digit);
            out.extend_from_slice(part(text, index, end));
            index = end;
            continue;
        }

        if is_word_start(Some(unit)) {
            let end = skip_while(text, index + 1, |unit| is_word_char(Some(unit)));
            out.extend_from_slice(part(text, index, end));
            index = end;
            continue;
        }

        if is_ascii_digit(unit)
            || (unit == DOT && is_digit(at(text, index + 1)) && !is_word_char(before(text, index)))
        {
            let mut end = number_end(text, index).unwrap_or(index + 1);
            if is_word_char(at(text, end)) {
                // A name that starts with digits (MySQL allows 1col): kept whole.
                end = skip_while(text, end, |unit| is_word_char(Some(unit)));
                out.extend_from_slice(part(text, index, end));
            } else {
                push_str(&mut out, DATABASE_LITERAL_PLACEHOLDER);
                count += 1;
            }
            index = end;
            continue;
        }

        out.push(unit);
        index += 1;
    }

    Lexed {
        out,
        count,
        end: index,
    }
}

/// `normalizeSqlText` on code units.
pub(super) fn normalize_units(sql: &[u16]) -> (Vec<u16>, usize) {
    if sql.is_empty() {
        return (Vec::new(), 0);
    }
    let lexed = lex_statement(sql, 0, false);
    (lexed.out, lexed.count)
}

/// Node's `normalizeSqlText`: one statement's text with every string and number literal made `?`
/// and a double-quoted word that could be a string made `"?"`. Pure and total: empty text is
/// empty.
pub fn normalize_sql_text(sql: &str) -> OutputRedaction {
    let (out, count) = normalize_units(&units_of(sql));
    OutputRedaction {
        text: String::from_utf16_lossy(&out),
        redaction_count: count,
    }
}

/// Node's `redactDatabaseQueryText`: [`normalize_sql_text`], the text only, for an executor that
/// normalizes a query column itself.
pub fn redact_database_query_text(sql: &str) -> String {
    normalize_sql_text(sql).text
}

/// Skip white space, "(" and comments before the first word of a statement.
pub(super) fn statement_start(text: &[u16]) -> usize {
    let mut index = 0;
    while let Some(unit) = at(text, index) {
        if is_js_space(unit) || unit == LPAREN {
            index += 1;
            continue;
        }
        if starts_at(text, index, "/*") {
            index = find_ascii(text, index + 2, "*/").map_or(text.len(), |close| close + 2);
            continue;
        }
        if starts_at(text, index, "--") {
            index = find_unit(text, index, LF).map_or(text.len(), |close| close + 1);
            continue;
        }
        break;
    }
    index
}

/// The keyword at `index`, uppercased, when a whole word stands there; "" otherwise.
pub(super) fn keyword_at(text: &[u16], index: usize) -> String {
    if index > 0 && is_word_char(before(text, index)) {
        return String::new();
    }
    let end = skip_while(text, index, |unit| {
        is_ascii_letter(unit) || unit == UNDERSCORE
    });
    if end == index {
        return String::new();
    }
    // "SELECT", "SELECT(", "SELECT*", "BEGIN;": never "selection" or "set_config".
    if let Some(after) = at(text, end) {
        if !is_js_space(after) && !matches!(after, 0x28 | 0x3B | 0x2A) {
            return String::new();
        }
    }
    String::from_utf16_lossy(part(text, index, end)).to_ascii_uppercase()
}

pub(super) fn looks_like_statement_units(text: &[u16]) -> bool {
    !text.is_empty()
        && STATEMENT_KEYWORDS.contains(&keyword_at(text, statement_start(text)).as_str())
}

/// Node's `looksLikeSqlStatement`: does this text start (after white space, "(" and comments)
/// like a statement?
#[cfg(any(test, feature = "testkit"))]
pub fn looks_like_sql_statement(text: &str) -> bool {
    looks_like_statement_units(&units_of(text))
}
