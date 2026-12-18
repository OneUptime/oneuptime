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

use crate::OutputRedaction;
use ou_resource_policy::AiResourceType;

/// What a string or number literal becomes (inside its quotes for a string).
pub const DATABASE_LITERAL_PLACEHOLDER: &str = "?";

/// What a credential becomes; the same marker the generic rules write.
pub const DATABASE_REDACTED_MARKER: &str = "[redacted]";

/// The whole output, when it could not be normalized safely.
pub const DATABASE_UNREDACTABLE_OUTPUT: &str =
    "[redacted: the database output could not be normalized, so it is withheld]";

/// Words that start a statement.
const STATEMENT_KEYWORDS: &[&str] = &[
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
const CONTINUATION_KEYWORDS: &[&str] = &[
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
const IDENTIFIER_CONTEXT_KEYWORDS: &[&str] = &[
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
const QUERY_KEYS: &[&str] = &[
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
const REDIS_DATA_WRITE_COMMANDS: &[&str] = &[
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
const CREDENTIAL_SETTING_NAME_PARTS: &[&str] = &[
    "pass",
    "pwd",
    "secret",
    "token",
    "credential",
    "masterauth",
    "primaryauth",
];

/// The Redis / Valkey settings whose value is a password.
const REDIS_CREDENTIAL_SETTINGS: &[&str] = &["requirepass", "masterauth", "primaryauth"];

/// `REDIS_SECRET_PARAMETER_REGEX`: a CONFIG SET parameter whose value is (or may be) a
/// credential holds one of these, compared lowercase.
const REDIS_SECRET_PARAMETER_PARTS: &[&str] =
    &["pass", "auth", "secret", "token", "key", "cred", "user"];

/// The keys `JSON_CREDENTIAL_SETTING_REGEX` reads a setting's name under, in its order.
const JSON_SETTING_NAME_KEYS: &[&str] = &[
    "name",
    "variable_name",
    "parameter",
    "param",
    "key",
    "setting_name",
];

const TAB: u16 = 0x09;
const LF: u16 = 0x0A;
const CR: u16 = 0x0D;
const SPACE: u16 = 0x20;
const DQUOTE: u16 = 0x22;
const DOLLAR: u16 = 0x24;
const SQUOTE: u16 = 0x27;
const LPAREN: u16 = 0x28;
const RPAREN: u16 = 0x29;
const COMMA: u16 = 0x2C;
const DOT: u16 = 0x2E;
const SLASH: u16 = 0x2F;
const COLON: u16 = 0x3A;
const EQUALS: u16 = 0x3D;
const LBRACKET: u16 = 0x5B;
const BACKSLASH: u16 = 0x5C;
const RBRACKET: u16 = 0x5D;
const UNDERSCORE: u16 = 0x5F;
const BACKTICK: u16 = 0x60;

// ---- Text as JavaScript reads it ------------------------------------------------------------

fn units_of(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// `text.charAt(index)`: `None` past the end.
fn at(text: &[u16], index: usize) -> Option<u16> {
    text.get(index).copied()
}

/// `text.charAt(index - 1)`: `None` at the start.
fn before(text: &[u16], index: usize) -> Option<u16> {
    index.checked_sub(1).and_then(|previous| at(text, previous))
}

/// `text.slice(start, end)`, clamped to the text as JavaScript clamps it.
fn part(text: &[u16], start: usize, end: usize) -> &[u16] {
    let end = end.min(text.len());
    text.get(start.min(end)..end).unwrap_or_default()
}

fn push_str(out: &mut Vec<u16>, text: &str) {
    out.extend(text.encode_utf16());
}

fn starts_with_ascii(text: &[u16], ascii: &str) -> bool {
    text.len() >= ascii.len()
        && text
            .iter()
            .zip(ascii.bytes())
            .all(|(&unit, byte)| unit == u16::from(byte))
}

fn eq_ascii(text: &[u16], ascii: &str) -> bool {
    text.len() == ascii.len() && starts_with_ascii(text, ascii)
}

fn ends_with_ascii(text: &[u16], ascii: &str) -> bool {
    text.len() >= ascii.len()
        && starts_with_ascii(part(text, text.len() - ascii.len(), text.len()), ascii)
}

/// `text.startsWith(ascii, index)`.
fn starts_at(text: &[u16], index: usize, ascii: &str) -> bool {
    starts_with_ascii(part(text, index, text.len()), ascii)
}

/// Where `word` ends when it stands at `index`, letters compared as the `i` flag compares them
/// without the `u` flag: ASCII letters only (no `ſ` for `s`, no Kelvin sign for `k`).
fn match_ci(text: &[u16], index: usize, word: &str) -> Option<usize> {
    let end = index.checked_add(word.len())?;
    let candidate = text.get(index..end)?;
    candidate
        .iter()
        .zip(word.bytes())
        .all(|(&unit, byte)| u8::try_from(unit).is_ok_and(|unit| unit.eq_ignore_ascii_case(&byte)))
        .then_some(end)
}

/// `text.indexOf(unit, from)`.
fn find_unit(text: &[u16], from: usize, unit: u16) -> Option<usize> {
    text.get(from..)?
        .iter()
        .position(|&candidate| candidate == unit)
        .map(|offset| from + offset)
}

/// `text.indexOf(needle, from)`. Linear for every needle searched here: each starts with a unit
/// it holds nowhere else but at its end (`$tag$`, `*/`, `; hex `), so a comparison never reads
/// past the next place a match could start.
fn find_units(text: &[u16], from: usize, needle: &[u16]) -> Option<usize> {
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

fn find_ascii(text: &[u16], from: usize, needle: &str) -> Option<usize> {
    find_units(text, from, &units_of(needle))
}

/// ECMAScript's white space and line terminators: what `\s` matches and `trim` takes off.
fn is_js_space(unit: u16) -> bool {
    matches!(
        unit,
        0x09..=0x0D
            | 0x20
            | 0xA0
            | 0x1680
            | 0x2000..=0x200A
            | 0x2028
            | 0x2029
            | 0x202F
            | 0x205F
            | 0x3000
            | 0xFEFF
    )
}

/// What `.` never matches.
fn is_line_terminator(unit: u16) -> bool {
    matches!(unit, LF | CR | 0x2028 | 0x2029)
}

fn is_ascii_letter(unit: u16) -> bool {
    matches!(unit, 0x41..=0x5A | 0x61..=0x7A)
}

fn is_ascii_digit(unit: u16) -> bool {
    matches!(unit, 0x30..=0x39)
}

fn is_ascii_alphanumeric(unit: u16) -> bool {
    is_ascii_letter(unit) || is_ascii_digit(unit)
}

/// `\w` without the `u` flag, what `\b` reads.
fn is_regex_word(unit: u16) -> bool {
    is_ascii_alphanumeric(unit) || unit == UNDERSCORE
}

/// `isWordChar`: a letter of a name, ASCII word characters and any non-ASCII unit.
fn is_word_char(unit: Option<u16>) -> bool {
    unit.is_some_and(|unit| unit > 127 || is_regex_word(unit) || unit == DOLLAR)
}

/// `isWordStart`.
fn is_word_start(unit: Option<u16>) -> bool {
    unit.is_some_and(|unit| unit > 127 || is_ascii_letter(unit) || unit == UNDERSCORE)
}

fn is_digit(unit: Option<u16>) -> bool {
    unit.is_some_and(is_ascii_digit)
}

fn is_quote(unit: Option<u16>) -> bool {
    matches!(unit, Some(SQUOTE | DQUOTE))
}

/// `\b` before a word character at `index`.
fn starts_word(text: &[u16], index: usize) -> bool {
    !before(text, index).is_some_and(is_regex_word)
}

fn skip_while(text: &[u16], from: usize, keep: impl Fn(u16) -> bool) -> usize {
    let mut index = from;
    while at(text, index).is_some_and(&keep) {
        index += 1;
    }
    index
}

/// `\s*`.
fn skip_js_space(text: &[u16], from: usize) -> usize {
    skip_while(text, from, is_js_space)
}

/// `[ \t]*`.
fn skip_space_tab(text: &[u16], from: usize) -> usize {
    skip_while(text, from, |unit| unit == SPACE || unit == TAB)
}

/// `String.prototype.trimEnd`.
fn trim_end(text: &[u16]) -> &[u16] {
    let mut end = text.len();
    while end > 0 && before(text, end).is_some_and(is_js_space) {
        end -= 1;
    }
    part(text, 0, end)
}

/// Already masked (by an earlier pass or an earlier run): kept, and not counted again.
fn is_placeholder(content: &[u16]) -> bool {
    eq_ascii(content, DATABASE_LITERAL_PLACEHOLDER) || eq_ascii(content, DATABASE_REDACTED_MARKER)
}

/// `toUpperCase` (a lone surrogate, which no keyword holds, reads as U+FFFD).
fn upper_case(text: &[u16]) -> String {
    String::from_utf16_lossy(text).to_uppercase()
}

/// `toLowerCase`, compared only against ASCII words (a lone surrogate reads as U+FFFD).
fn lower_case(text: &[u16]) -> String {
    String::from_utf16_lossy(text).to_lowercase()
}

/// Does `haystack`, read with ASCII letters lowercased, hold `needle` (lowercase ASCII)?
fn contains_ascii_ci(haystack: &[u16], needle: &str) -> bool {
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
fn scan_single_quoted(text: &[u16], start: usize) -> usize {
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
fn scan_quoted(text: &[u16], start: usize, quote: u16) -> usize {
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
fn is_closed(text: &[u16], start: usize, end: usize, quote: u16) -> bool {
    end.saturating_sub(start) >= 2 && before(text, end) == Some(quote)
}

/// The last word already written (uppercased) and the last non-space unit.
fn last_word_of(out: &[u16]) -> (String, Option<u16>) {
    let end = trim_end(out).len();
    let last = before(out, end);
    let mut begin = end;
    while begin > 0 && is_word_char(before(out, begin)) {
        begin -= 1;
    }
    (upper_case(part(out, begin, end)), last)
}

/// Can the double-quoted word ending at `end` only be a name?
fn is_identifier_position(out: &[u16], text: &[u16], end: usize) -> bool {
    if at(text, end) == Some(DOT) {
        return true;
    }
    let (word, last) = last_word_of(out);
    last == Some(DOT) || IDENTIFIER_CONTEXT_KEYWORDS.contains(&word.as_str())
}

/// `DOLLAR_TAG_REGEX` (`/\$(?:[A-Za-z_][A-Za-z0-9_]*)?\$/y`): where the tag at `index` ends.
fn dollar_tag_end(text: &[u16], index: usize) -> Option<usize> {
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
fn exponent_end(text: &[u16], index: usize) -> usize {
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
fn number_end(text: &[u16], index: usize) -> Option<usize> {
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

struct Lexed {
    out: Vec<u16>,
    count: usize,
    /// Where the statement stopped in the text (its length when it ran to the end).
    end: usize,
}

/// Normalize the statement starting at `start`. With `stop_at_column` (plain text output) it
/// stops at a tab or " | " outside quotes: the next column of a table, not more of the statement.
fn lex_statement(text: &[u16], start: usize, stop_at_column: bool) -> Lexed {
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
fn normalize_units(sql: &[u16]) -> (Vec<u16>, usize) {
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
fn statement_start(text: &[u16]) -> usize {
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
fn keyword_at(text: &[u16], index: usize) -> String {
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

fn looks_like_statement_units(text: &[u16]) -> bool {
    !text.is_empty()
        && STATEMENT_KEYWORDS.contains(&keyword_at(text, statement_start(text)).as_str())
}

/// Node's `looksLikeSqlStatement`: does this text start (after white space, "(" and comments)
/// like a statement?
pub fn looks_like_sql_statement(text: &str) -> bool {
    looks_like_statement_units(&units_of(text))
}

// ---- JSON strings ----------------------------------------------------------------------------

fn hex_value(unit: u16) -> Option<u32> {
    char::from_u32(u32::from(unit))?.to_digit(16)
}

/// `JSON.parse('"' + body + '"')`: the string's code units, `None` when it is not valid JSON.
fn decode_json_string(body: &[u16]) -> Option<Vec<u16>> {
    let mut out = Vec::with_capacity(body.len());
    let mut index = 0;
    while let Some(unit) = at(body, index) {
        match unit {
            BACKSLASH => {
                let decoded = match at(body, index + 1)? {
                    DQUOTE => DQUOTE,
                    BACKSLASH => BACKSLASH,
                    SLASH => SLASH,
                    0x62 => 0x08,
                    0x66 => 0x0C,
                    0x6E => LF,
                    0x72 => CR,
                    0x74 => TAB,
                    0x75 => {
                        let digits = body.get(index + 2..index + 6)?;
                        let mut value: u32 = 0;
                        for &digit in digits {
                            value = value * 16 + hex_value(digit)?;
                        }
                        out.push(u16::try_from(value).ok()?);
                        index += 6;
                        continue;
                    }
                    _ => return None,
                };
                out.push(decoded);
                index += 2;
            }
            DQUOTE | 0x00..=0x1F => return None,
            _ => {
                out.push(unit);
                index += 1;
            }
        }
    }
    Some(out)
}

fn push_unicode_escape(out: &mut Vec<u16>, unit: u16) {
    push_str(out, &format!("\\u{unit:04x}"));
}

/// `JSON.stringify(text)` for a string: a lone surrogate is written as its escape.
fn push_json_string(out: &mut Vec<u16>, text: &[u16]) {
    out.push(DQUOTE);
    let mut index = 0;
    while let Some(unit) = at(text, index) {
        match unit {
            DQUOTE => push_str(out, "\\\""),
            BACKSLASH => push_str(out, "\\\\"),
            0x08 => push_str(out, "\\b"),
            0x0C => push_str(out, "\\f"),
            LF => push_str(out, "\\n"),
            CR => push_str(out, "\\r"),
            TAB => push_str(out, "\\t"),
            0x00..=0x1F => push_unicode_escape(out, unit),
            0xD800..=0xDBFF => match at(text, index + 1) {
                Some(low @ 0xDC00..=0xDFFF) => {
                    out.push(unit);
                    out.push(low);
                    index += 2;
                    continue;
                }
                _ => push_unicode_escape(out, unit),
            },
            0xDC00..=0xDFFF => push_unicode_escape(out, unit),
            _ => out.push(unit),
        }
        index += 1;
    }
    out.push(DQUOTE);
}

struct JsonStringScan {
    /// After the closing quote when closed; else where the scan stopped (a line break or the end).
    end: usize,
    closed: bool,
}

/// The JSON string opening at `start`: backslash escapes only, and never past a line break (JSON
/// strings hold none). When one does not close before the line ends, no later quote on that line
/// can close one either (every quote after it is escaped, and a scan from an escaped quote pairs
/// the backslashes after it the same way), so callers skip to the next line: the scans stay
/// linear on hostile text.
fn scan_json_string(text: &[u16], start: usize) -> JsonStringScan {
    let mut index = start + 1;
    while let Some(unit) = at(text, index) {
        if unit == BACKSLASH {
            if index + 1 >= text.len() || at(text, index + 1) == Some(LF) {
                return JsonStringScan {
                    end: index + 1,
                    closed: false,
                };
            }
            index += 2;
            continue;
        }
        if unit == LF {
            return JsonStringScan {
                end: index,
                closed: false,
            };
        }
        if unit == DQUOTE {
            return JsonStringScan {
                end: index + 1,
                closed: true,
            };
        }
        index += 1;
    }
    JsonStringScan {
        end: text.len(),
        closed: false,
    }
}

fn is_query_key(key: &[u16]) -> bool {
    QUERY_KEYS.contains(&lower_case(key).as_str())
}

/// JSON string values that hold statement text: under a query-like key, or starting like a
/// statement. Decoded, normalized and re-encoded in place; keys and every other string stay unit
/// for unit.
fn mask_json_statement_strings(text: &[u16]) -> (Vec<u16>, usize) {
    let mut out = Vec::with_capacity(text.len());
    let mut cursor = 0;
    let mut count = 0;
    let mut index = 0;
    // Where the last query-like key's colon ended, while its value may follow.
    let mut query_key_end: Option<usize> = None;

    while index < text.len() {
        let Some(quote) = find_unit(text, index, DQUOTE) else {
            break;
        };
        let scan = scan_json_string(text, quote);
        if !scan.closed {
            index = scan.end + 1;
            query_key_end = None;
            continue;
        }

        let body = part(text, quote + 1, scan.end - 1);
        let after = skip_js_space(text, scan.end);
        if at(text, after) == Some(COLON) {
            query_key_end = decode_json_string(body)
                .filter(|key| is_query_key(key))
                .map(|_| after + 1);
            index = after + 1;
            continue;
        }

        let is_query_value =
            query_key_end.is_some_and(|key_end| trim_end(part(text, key_end, quote)).is_empty());
        query_key_end = None;
        index = scan.end;

        let decoded = decode_json_string(body);
        let value: &[u16] = decoded.as_deref().unwrap_or(body);
        if !is_query_value && !looks_like_statement_units(value) {
            continue;
        }

        let (normalized, normalized_count) = normalize_units(value);
        if normalized_count == 0 {
            continue;
        }

        count += normalized_count;
        out.extend_from_slice(part(text, cursor, quote));
        if decoded.is_some() {
            push_json_string(&mut out, &normalized);
        } else {
            out.push(DQUOTE);
            for unit in normalized {
                if unit == BACKSLASH || unit == DQUOTE {
                    out.push(BACKSLASH);
                }
                out.push(unit);
            }
            out.push(DQUOTE);
        }
        cursor = scan.end;
    }

    out.extend_from_slice(part(text, cursor, text.len()));
    (out, count)
}

/// `(?:[^"\\\n]|\\.)*` from `from`.
fn scan_json_body(text: &[u16], from: usize) -> usize {
    let mut index = from;
    while let Some(unit) = at(text, index) {
        if unit == BACKSLASH {
            match at(text, index + 1) {
                Some(next) if !is_line_terminator(next) => {
                    index += 2;
                    continue;
                }
                _ => break,
            }
        }
        if unit == DQUOTE || unit == LF {
            break;
        }
        index += 1;
    }
    index
}

/// `\s*:\s*"` from `from`: where the string after it starts.
fn after_colon_and_quote(text: &[u16], from: usize) -> Option<usize> {
    let colon = skip_js_space(text, from);
    if at(text, colon) != Some(COLON) {
        return None;
    }
    let quote = skip_js_space(text, colon + 1);
    (at(text, quote) == Some(DQUOTE)).then_some(quote + 1)
}

/// A match of `JSON_CREDENTIAL_SETTING_REGEX`: a setting's name and the property right after it.
struct SettingMatch {
    end: usize,
    name_start: usize,
    name_end: usize,
    value_start: usize,
    value_end: usize,
}

/// `JSON_CREDENTIAL_SETTING_REGEX` at `start`:
/// `"(?:name|variable_name|parameter|param|key|setting_name)"\s*:\s*"(name)"\s*,\s*"[A-Za-z_]+"
/// \s*:\s*"(value)"`, a name or value being `(?:[^"\\\n]|\\.)*` (`gi`). Each piece is read once:
/// none can give back what it took and still let the next one match.
fn json_credential_setting_at(text: &[u16], start: usize) -> Option<SettingMatch> {
    if at(text, start) != Some(DQUOTE) {
        return None;
    }
    let key_end = JSON_SETTING_NAME_KEYS.iter().find_map(|key| {
        match_ci(text, start + 1, key).filter(|&end| at(text, end) == Some(DQUOTE))
    })?;
    let name_start = after_colon_and_quote(text, key_end + 1)?;
    let name_end = scan_json_body(text, name_start);
    if at(text, name_end) != Some(DQUOTE) {
        return None;
    }
    let comma = skip_js_space(text, name_end + 1);
    if at(text, comma) != Some(COMMA) {
        return None;
    }
    let key = skip_js_space(text, comma + 1);
    if at(text, key) != Some(DQUOTE) {
        return None;
    }
    let property_end = skip_while(text, key + 1, |unit| {
        is_ascii_letter(unit) || unit == UNDERSCORE
    });
    if property_end == key + 1 || at(text, property_end) != Some(DQUOTE) {
        return None;
    }
    let value_start = after_colon_and_quote(text, property_end + 1)?;
    let value_end = scan_json_body(text, value_start);
    if at(text, value_end) != Some(DQUOTE) {
        return None;
    }
    Some(SettingMatch {
        end: value_end + 1,
        name_start,
        name_end,
        value_start,
        value_end,
    })
}

fn is_credential_setting_name(name: &[u16]) -> bool {
    CREDENTIAL_SETTING_NAME_PARTS
        .iter()
        .any(|needle| contains_ascii_ci(name, needle))
        || (name.len() >= 4 && contains_ascii_ci(part(name, name.len() - 4, name.len()), "auth"))
}

/// JavaScript's `text.replace(globalRegex, callback)`: every match `matcher` finds, searching
/// from the start and on after each match; `replace` writes what the match from `start` to `end`
/// becomes.
fn replace_matches<M>(
    text: &[u16],
    matcher: impl Fn(&[u16], usize) -> Option<(usize, M)>,
    mut replace: impl FnMut(&mut Vec<u16>, usize, usize, M),
) -> Vec<u16> {
    let mut out = Vec::with_capacity(text.len());
    let mut copied = 0;
    let mut index = 0;
    while index < text.len() {
        match matcher(text, index) {
            Some((end, found)) => {
                out.extend_from_slice(part(text, copied, index));
                replace(&mut out, index, end, found);
                copied = end;
                index = end.max(index + 1);
            }
            None => index += 1,
        }
    }
    out.extend_from_slice(part(text, copied, text.len()));
    out
}

/// A credential setting listed as a name/value object (`{"name": "requirepass", "value": ...}`
/// or pg_settings' `{"name": ..., "setting": ...}`): the property right after the name is masked,
/// whatever it is called.
fn mask_json_credential_settings(text: &[u16]) -> (Vec<u16>, usize) {
    let mut count = 0;
    let masked = replace_matches(
        text,
        |text, start| json_credential_setting_at(text, start).map(|found| (found.end, found)),
        |out, start, end, found| {
            let name = part(text, found.name_start, found.name_end);
            let value = part(text, found.value_start, found.value_end);
            if !is_credential_setting_name(name) || value.is_empty() || is_placeholder(value) {
                out.extend_from_slice(part(text, start, end));
                return;
            }
            count += 1;
            out.extend_from_slice(part(text, start, found.value_start));
            push_str(out, DATABASE_REDACTED_MARKER);
            out.push(DQUOTE);
        },
    );
    (masked, count)
}

// ---- Redis commands --------------------------------------------------------------------------

/// `redisMaskedIndexes`: which arguments of a Redis command (`args[0]` is the command) are
/// secrets or data, as a flag per argument.
fn redis_masked_arguments<S: AsRef<str>>(args: &[S]) -> Vec<bool> {
    let lower: Vec<String> = args.iter().map(|arg| arg.as_ref().to_lowercase()).collect();
    let word = |index: usize| lower.get(index).map_or("", String::as_str);
    let command = word(0);
    let mut masked = vec![false; args.len()];
    let mut mask = |index: usize| {
        if index > 0 {
            if let Some(flag) = masked.get_mut(index) {
                *flag = true;
            }
        }
    };

    if command == "auth" {
        (1..args.len()).for_each(&mut mask);
    } else if command == "hello" || command == "migrate" {
        for index in 1..args.len() {
            if word(index) == "auth" {
                mask(index + 1);
                // HELLO protover AUTH username password
                if command == "hello" {
                    mask(index + 2);
                }
            } else if word(index) == "auth2" {
                mask(index + 1);
                mask(index + 2);
            }
        }
    } else if command == "config" && word(1) == "set" {
        let mut index = 2;
        while index + 1 < args.len() {
            if REDIS_SECRET_PARAMETER_PARTS
                .iter()
                .any(|secret| word(index).contains(secret))
            {
                mask(index + 1);
            }
            index += 2;
        }
    } else if command == "acl" && word(1) == "setuser" {
        // A rule that sets or removes a password (>pw, <pw) or its hash (#h, !h).
        for (index, arg) in args.iter().enumerate().skip(3) {
            if arg.as_ref().starts_with(['<', '>', '#', '!']) {
                mask(index);
            }
        }
    } else if REDIS_DATA_WRITE_COMMANDS.contains(&command) {
        (2..args.len()).for_each(&mut mask);
    }

    // A credential setting followed by its value, wherever it sits (a CONFIG GET reply).
    for index in 0..args.len().saturating_sub(1) {
        if REDIS_CREDENTIAL_SETTINGS.contains(&word(index)) {
            mask(index + 1);
        }
    }

    masked
}

/// Node's `redactRedisCommandArguments`: a Redis command's arguments (`args[0]` is the command)
/// with its secret and data arguments replaced by the redaction marker, the same arguments the
/// output hook masks in a JSON array. For an executor that prints a command it read from the
/// server (SLOWLOG GET): masked before anything can cut the array short or encode it as a JSON
/// string inside a JSON document. Node read an argument that is not a string as
/// `String(arg ?? "")`; callers here hold strings already.
pub fn redact_redis_command_arguments(args: &[String]) -> Vec<String> {
    let masked = redis_masked_arguments(args);
    args.iter()
        .zip(masked)
        .map(|(word, masked)| {
            if masked && !is_placeholder(&units_of(word)) {
                DATABASE_REDACTED_MARKER.to_string()
            } else {
                word.clone()
            }
        })
        .collect()
}

/// `JSON_ARRAY_START_REGEX` (`/\[\s*"/g`) from `from`: where the next array of strings opens.
fn find_array_start(text: &[u16], from: usize) -> Option<usize> {
    let mut start = from;
    while let Some(bracket) = find_unit(text, start, LBRACKET) {
        if at(text, skip_js_space(text, bracket + 1)) == Some(DQUOTE) {
            return Some(bracket);
        }
        start = bracket + 1;
    }
    None
}

struct JsonArrayElement {
    /// Where the element's body (inside its quotes) starts and ends.
    start: usize,
    end: usize,
    value: Vec<u16>,
}

/// JSON arrays of strings that are a Redis command (SLOWLOG entries, a CONFIG GET reply): secret
/// and data arguments are masked in place.
fn mask_redis_command_arrays(text: &[u16]) -> (Vec<u16>, usize) {
    let mut out = Vec::with_capacity(text.len());
    let mut cursor = 0;
    let mut count = 0;
    let mut next = find_array_start(text, 0);

    while let Some(bracket) = next {
        let mut elements: Vec<JsonArrayElement> = Vec::new();
        let mut index = bracket + 1;

        while index < text.len() {
            index = skip_js_space(text, index);
            if at(text, index) != Some(DQUOTE) {
                break;
            }
            let scan = scan_json_string(text, index);
            if !scan.closed {
                // Nothing later on this line can close a string: go on from the next line.
                index = scan.end + 1;
                break;
            }
            let body = part(text, index + 1, scan.end - 1);
            elements.push(JsonArrayElement {
                start: index + 1,
                end: scan.end - 1,
                value: decode_json_string(body).unwrap_or_else(|| body.to_vec()),
            });
            index = skip_js_space(text, scan.end);
            if at(text, index) != Some(COMMA) {
                break;
            }
            index += 1;
        }

        let values: Vec<String> = elements
            .iter()
            .map(|element| String::from_utf16_lossy(&element.value))
            .collect();
        let masked = redis_masked_arguments(&values);
        for (element, masked) in elements.iter().zip(masked) {
            if element.start >= cursor && masked && !is_placeholder(&element.value) {
                out.extend_from_slice(part(text, cursor, element.start));
                push_str(&mut out, DATABASE_REDACTED_MARKER);
                cursor = element.end;
                count += 1;
            }
        }

        next = find_array_start(text, index.max(bracket + 1));
    }

    out.extend_from_slice(part(text, cursor, text.len()));
    (out, count)
}

// ---- Credentials in plain text ---------------------------------------------------------------

/// `TEXT_ARGUMENT` (`(?:[^\s"'\]\\]|\\.)+`) from `from`: where the argument ends.
fn scan_text_argument(text: &[u16], from: usize) -> usize {
    let mut index = from;
    while let Some(unit) = at(text, index) {
        if unit == BACKSLASH {
            match at(text, index + 1) {
                Some(next) if !is_line_terminator(next) => {
                    index += 2;
                    continue;
                }
                _ => break,
            }
        }
        if is_js_space(unit) || matches!(unit, DQUOTE | SQUOTE | RBRACKET) {
            break;
        }
        index += 1;
    }
    index
}

/// `[^\s\]]+`: a word of a Redis command line.
fn skip_bare_word(text: &[u16], from: usize) -> usize {
    skip_while(text, from, |unit| !is_js_space(unit) && unit != RBRACKET)
}

/// `(?:[ \t]+TEXT_ARGUMENT)?` from `from`: where the optional second argument ends.
fn optional_second_argument(text: &[u16], from: usize) -> usize {
    let second = skip_space_tab(text, from);
    if second > from {
        let end = scan_text_argument(text, second);
        if end > second {
            return end;
        }
    }
    from
}

/// A match of `PASSWORD_PHRASE_REGEX`: the phrase, the separator and the quoted value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PhraseMatch {
    phrase_end: usize,
    separator_end: usize,
    end: usize,
}

/// The quoted value at `start` (`'(?:[^'\\\n]|\\.|'')*'?`, or the same with double quotes).
fn scan_phrase_value(text: &[u16], start: usize, quote: u16) -> usize {
    let mut index = start + 1;
    while let Some(unit) = at(text, index) {
        if unit == BACKSLASH {
            match at(text, index + 1) {
                Some(next) if !is_line_terminator(next) => {
                    index += 2;
                    continue;
                }
                _ => break,
            }
        }
        if unit == quote {
            if at(text, index + 1) == Some(quote) {
                index += 2;
                continue;
            }
            break;
        }
        if unit == LF {
            break;
        }
        index += 1;
    }
    if at(text, index) == Some(quote) {
        index += 1;
    }
    index
}

/// The separator and the value after a phrase ending at `phrase_end`: `\s*=\s*(?:\(\s*)?`, else
/// `\s*\(\s*`, else `\s+`, then a quote. Which one can match is settled by the first unit after
/// the white space, so the white space is read once.
fn separator_and_value(text: &[u16], phrase_end: usize) -> Option<PhraseMatch> {
    let gap = skip_js_space(text, phrase_end);
    let value = match at(text, gap) {
        Some(EQUALS) => {
            let after = skip_js_space(text, gap + 1);
            if at(text, after) == Some(LPAREN) {
                skip_js_space(text, after + 1)
            } else {
                after
            }
        }
        Some(LPAREN) => skip_js_space(text, gap + 1),
        _ if gap > phrase_end => gap,
        _ => return None,
    };
    let quote = at(text, value).filter(|&unit| unit == SQUOTE || unit == DQUOTE)?;
    Some(PhraseMatch {
        phrase_end,
        separator_end: value,
        end: scan_phrase_value(text, value, quote),
    })
}

/// After IDENTIFIED ... BY|AS ending at `by_end`: `(?:\s+PASSWORD)?`, then the separator.
fn identified_tail(text: &[u16], by_end: usize) -> Option<PhraseMatch> {
    let gap = skip_js_space(text, by_end);
    if gap > by_end {
        if let Some(found) =
            match_ci(text, gap, "PASSWORD").and_then(|end| separator_and_value(text, end))
        {
            return Some(found);
        }
    }
    separator_and_value(text, by_end)
}

fn by_or_as(text: &[u16], index: usize) -> Option<usize> {
    match_ci(text, index, "BY").or_else(|| match_ci(text, index, "AS"))
}

/// After IDENTIFIED WITH ending at `with`: `\s+[A-Za-z0-9_$]+\s+(?:BY|AS)`, then the rest. Each
/// piece is read only once the one before it matched, as the regex reads them.
fn identified_with_plugin(text: &[u16], with: usize) -> Option<PhraseMatch> {
    let plugin = skip_js_space(text, with);
    if plugin == with {
        return None;
    }
    let plugin_end = skip_while(text, plugin, |unit| is_regex_word(unit) || unit == DOLLAR);
    if plugin_end == plugin {
        return None;
    }
    let by = skip_js_space(text, plugin_end);
    if by == plugin_end {
        return None;
    }
    by_or_as(text, by).and_then(|end| identified_tail(text, end))
}

/// `PASSWORD_PHRASE_REGEX` at `start`: PASSWORD 'x', ENCRYPTED PASSWORD "x", PASSWORD('x'),
/// PASSWORD = 'x', IDENTIFIED BY 'x', IDENTIFIED WITH plugin BY|AS 'x'. Quoted values only, and
/// only after a space, "=" or "(".
fn password_phrase_at(text: &[u16], start: usize) -> Option<PhraseMatch> {
    if !starts_word(text, start) {
        return None;
    }

    // IDENTIFIED\s+(?:WITH\s+[A-Za-z0-9_$]+\s+)?(?:BY|AS)(?:\s+PASSWORD)?
    if let Some(identified) = match_ci(text, start, "IDENTIFIED") {
        let gap = skip_js_space(text, identified);
        if gap == identified {
            return None;
        }
        if let Some(found) =
            match_ci(text, gap, "WITH").and_then(|with| identified_with_plugin(text, with))
        {
            return Some(found);
        }
        return by_or_as(text, gap).and_then(|end| identified_tail(text, end));
    }

    // (?:(?:UN)?ENCRYPTED\s+)?PASSWORD
    let encrypted = match_ci(text, start, "UN")
        .and_then(|un| match_ci(text, un, "ENCRYPTED"))
        .or_else(|| match_ci(text, start, "ENCRYPTED"));
    if let Some(encrypted) = encrypted {
        let password = skip_js_space(text, encrypted);
        if password > encrypted {
            if let Some(found) =
                match_ci(text, password, "PASSWORD").and_then(|end| separator_and_value(text, end))
            {
                return Some(found);
            }
        }
    }
    match_ci(text, start, "PASSWORD").and_then(|end| separator_and_value(text, end))
}

/// A match of `REDIS_AUTH_REGEX`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AuthMatch {
    /// `(^|[[("'\t)]|[:=|] )([ \t]*)(auth)([ \t]+)((?:[^"\\\]\n]|\\.)+)`: where each group ends
    /// (the lead starts where the match does).
    Auth {
        lead_end: usize,
        space_end: usize,
        auth_end: usize,
        gap_end: usize,
        end: usize,
    },
    /// `\t[ \t]*`: spaces and tabs no AUTH follows, put back as they were, so the search goes on
    /// after them rather than reading the same run again from each of its tabs.
    Tabs { end: usize },
}

/// `(?:[^"\\\]\n]|\\.)+` from `from`: where AUTH's arguments end.
fn scan_auth_arguments(text: &[u16], from: usize) -> usize {
    let mut index = from;
    while let Some(unit) = at(text, index) {
        if unit == BACKSLASH {
            match at(text, index + 1) {
                Some(next) if !is_line_terminator(next) => {
                    index += 2;
                    continue;
                }
                _ => break,
            }
        }
        if matches!(unit, DQUOTE | RBRACKET | LF) {
            break;
        }
        index += 1;
    }
    index
}

/// `([ \t]*)(auth)([ \t]+)(arguments)` after a lead ending at `lead_end`. When no argument
/// follows the spaces and tabs after AUTH, they give their last one back to be the argument.
fn auth_after_lead(text: &[u16], lead_end: usize) -> Option<AuthMatch> {
    let space_end = skip_space_tab(text, lead_end);
    let auth_end = match_ci(text, space_end, "auth")?;
    let gap_end = skip_space_tab(text, auth_end);
    if gap_end == auth_end {
        return None;
    }
    let end = scan_auth_arguments(text, gap_end);
    if end > gap_end {
        return Some(AuthMatch::Auth {
            lead_end,
            space_end,
            auth_end,
            gap_end,
            end,
        });
    }
    if gap_end - auth_end >= 2 {
        return Some(AuthMatch::Auth {
            lead_end,
            space_end,
            auth_end,
            gap_end: gap_end - 1,
            end: scan_auth_arguments(text, gap_end - 1),
        });
    }
    None
}

/// `REDIS_AUTH_REGEX` (`gim`) at `start`: AUTH [username] password where a Redis command starts
/// (a line, a quoted field, a list item, after ": ", "= " or "| "); `cmd=auth` in CLIENT LIST
/// names the command only and is left.
fn redis_auth_at(text: &[u16], start: usize) -> Option<AuthMatch> {
    let unit = at(text, start);
    let line_start = start == 0 || before(text, start).is_some_and(is_line_terminator);
    let leads = [
        line_start.then_some(start),
        matches!(
            unit,
            Some(LBRACKET | LPAREN | DQUOTE | SQUOTE | TAB | RPAREN)
        )
        .then_some(start + 1),
        (matches!(unit, Some(0x3A | 0x3D | 0x7C)) && at(text, start + 1) == Some(SPACE))
            .then_some(start + 2),
    ];
    if let Some(found) = leads
        .into_iter()
        .flatten()
        .find_map(|lead_end| auth_after_lead(text, lead_end))
    {
        return Some(found);
    }
    (unit == Some(TAB)).then(|| AuthMatch::Tabs {
        end: skip_space_tab(text, start + 1),
    })
}

fn auth_match_end(found: AuthMatch) -> usize {
    match found {
        AuthMatch::Auth { end, .. } | AuthMatch::Tabs { end } => end,
    }
}

/// `REDIS_HELLO_AUTH_REGEX` at `start`: `\bhello[ \t]+[^\s\]]+[ \t]+auth[ \t]+`, then the
/// username and the optional password (`gi`). Where the match ends, and where the first argument
/// starts and ends.
fn hello_auth_at(text: &[u16], start: usize) -> Option<(usize, (usize, usize))> {
    if !starts_word(text, start) {
        return None;
    }
    // Each piece is read only once the one before it matched, as the regex reads them: a word
    // read ahead after a "hello" no space follows would read "-hello-hello-..." once per hello.
    let hello = match_ci(text, start, "hello")?;
    let version = skip_space_tab(text, hello);
    if version == hello {
        return None;
    }
    let version_end = skip_bare_word(text, version);
    if version_end == version {
        return None;
    }
    let auth = skip_space_tab(text, version_end);
    if auth == version_end {
        return None;
    }
    let auth_end = match_ci(text, auth, "auth")?;
    let first = skip_space_tab(text, auth_end);
    if first == auth_end {
        return None;
    }
    let first_end = scan_text_argument(text, first);
    if first_end == first {
        return None;
    }
    Some((
        optional_second_argument(text, first_end),
        (first, first_end),
    ))
}

/// The arguments of a MIGRATE match.
struct MigrateMatch {
    auth_start: usize,
    auth_end: usize,
    first: usize,
    first_end: usize,
}

/// `[ \t]+(auth2?)[ \t]+TEXT_ARGUMENT(?:[ \t]+TEXT_ARGUMENT)?` after MIGRATE's words.
fn migrate_auth_after(text: &[u16], from: usize) -> Option<(usize, MigrateMatch)> {
    let auth_start = skip_space_tab(text, from);
    if auth_start == from {
        return None;
    }
    let auth = match_ci(text, auth_start, "auth")?;
    let with_two = (at(text, auth) == Some(0x32)).then_some(auth + 1);
    [with_two, Some(auth)]
        .into_iter()
        .flatten()
        .find_map(|auth_end| {
            let first = skip_space_tab(text, auth_end);
            let first_end = scan_text_argument(text, first);
            (first > auth_end && first_end > first).then(|| {
                (
                    optional_second_argument(text, first_end),
                    MigrateMatch {
                        auth_start,
                        auth_end,
                        first,
                        first_end,
                    },
                )
            })
        })
}

/// `REDIS_MIGRATE_AUTH_REGEX` at `start`: MIGRATE host port key|"" db timeout [COPY] [REPLACE]
/// AUTH password | AUTH2 username password; AUTH comes after five to seven words, the fewest
/// first (`{5,7}?`).
fn migrate_auth_at(text: &[u16], start: usize) -> Option<(usize, MigrateMatch)> {
    if !starts_word(text, start) {
        return None;
    }
    let mut word_end = match_ci(text, start, "migrate")?;
    for words in 1..=7 {
        let word = skip_space_tab(text, word_end);
        if word == word_end {
            return None;
        }
        let next = skip_bare_word(text, word);
        if next == word {
            return None;
        }
        word_end = next;
        if words >= 5 {
            if let Some(found) = migrate_auth_after(text, word_end) {
                return Some(found);
            }
        }
    }
    None
}

/// `(["']?[ \t]*\r?\n[ \t]*(?:\d+\)[ \t]*)?)["']?` then the value: a redis-cli CONFIG GET reply,
/// `1) "requirepass"` / `2) "value"`. Where the value starts and ends.
fn setting_value_on_next_line(text: &[u16], from: usize) -> Option<(usize, usize)> {
    let quote_end = if is_quote(at(text, from)) {
        from + 1
    } else {
        from
    };
    let line_break = skip_space_tab(text, quote_end);
    let next_line = if at(text, line_break) == Some(CR) && at(text, line_break + 1) == Some(LF) {
        line_break + 2
    } else if at(text, line_break) == Some(LF) {
        line_break + 1
    } else {
        return None;
    };
    let item = skip_space_tab(text, next_line);
    let digits_end = skip_while(text, item, is_ascii_digit);
    if digits_end > item && at(text, digits_end) == Some(RPAREN) {
        if let Some(found) = quoted_text_argument(text, skip_space_tab(text, digits_end + 1)) {
            return Some(found);
        }
    }
    quoted_text_argument(text, item)
}

/// `["']?` then `TEXT_ARGUMENT` at `from`.
fn quoted_text_argument(text: &[u16], from: usize) -> Option<(usize, usize)> {
    if is_quote(at(text, from)) {
        let end = scan_text_argument(text, from + 1);
        if end > from + 1 {
            return Some((from + 1, end));
        }
    }
    let end = scan_text_argument(text, from);
    (end > from).then_some((from, end))
}

/// `REDIS_CREDENTIAL_SETTING_REGEX` at `start`: requirepass / masterauth (primaryauth on
/// Valkey) and the value after it, on the next line or after spaces (`gi`). Where the match
/// ends, and where the value starts.
fn credential_setting_at(text: &[u16], start: usize) -> Option<(usize, usize)> {
    if !starts_word(text, start) {
        return None;
    }
    let name_end = REDIS_CREDENTIAL_SETTINGS
        .iter()
        .find_map(|name| match_ci(text, start, name))?;
    if at(text, name_end).is_some_and(is_regex_word) {
        return None;
    }
    let (value, value_end) = setting_value_on_next_line(text, name_end).or_else(|| {
        let value = skip_space_tab(text, name_end);
        if value == name_end {
            return None;
        }
        quoted_text_argument(text, value)
    })?;
    Some((value_end, value))
}

/// `isMaskedWord`: a quote on each end taken off, the placeholder or a redaction marker.
fn is_masked_word(value: &[u16]) -> bool {
    let start = usize::from(is_quote(at(value, 0)));
    let end = if value.len() >= 2 && is_quote(value.last().copied()) {
        value.len() - 1
    } else {
        value.len()
    };
    let bare = part(value, start, end);
    is_placeholder(bare) || starts_with_ascii(bare, "[redacted")
}

/// `maskWord`: a word not already masked becomes the marker, and is counted.
fn mask_word(out: &mut Vec<u16>, word: &[u16], count: &mut usize) {
    if word.is_empty() || is_masked_word(word) {
        out.extend_from_slice(word);
    } else {
        *count += 1;
        push_str(out, DATABASE_REDACTED_MARKER);
    }
}

/// `maskWords`: "  user  pass" becomes "  [redacted]  [redacted]", each word masked and the
/// spacing kept.
fn mask_words(out: &mut Vec<u16>, words: &[u16], count: &mut usize) {
    let mut index = 0;
    while let Some(unit) = at(words, index) {
        if is_js_space(unit) {
            out.push(unit);
            index += 1;
            continue;
        }
        let end = skip_while(words, index, |unit| !is_js_space(unit));
        mask_word(out, part(words, index, end), count);
        index = end;
    }
}

fn mask_secret_phrases(text: &[u16]) -> (Vec<u16>, usize) {
    let mut count = 0;

    let text = replace_matches(
        text,
        |text, start| password_phrase_at(text, start).map(|found| (found.end, found)),
        |out, start, end, found| {
            let value = part(text, found.separator_end, end);
            let quote = at(value, 0);
            let mut body = part(value, 1, value.len());
            if quote.is_some() && body.last().copied() == quote {
                body = part(body, 0, body.len() - 1);
            }
            if body.is_empty() || is_masked_word(body) {
                out.extend_from_slice(part(text, start, end));
                return;
            }
            count += 1;
            out.extend_from_slice(part(text, start, found.separator_end));
            out.extend(quote);
            push_str(out, DATABASE_REDACTED_MARKER);
            out.extend(quote);
        },
    );

    let text = replace_matches(
        &text,
        |text, start| redis_auth_at(text, start).map(|found| (auth_match_end(found), found)),
        |out, start, end, found| {
            let AuthMatch::Auth { gap_end, .. } = found else {
                out.extend_from_slice(part(&text, start, end));
                return;
            };
            let arguments = part(&text, gap_end, end);
            // trimEnd takes off exactly the white space \s matches, and reads the text once.
            let words = trim_end(arguments);
            if words.is_empty() || is_masked_word(words) {
                out.extend_from_slice(part(&text, start, end));
                return;
            }
            count += 1;
            out.extend_from_slice(part(&text, start, gap_end));
            push_str(out, DATABASE_REDACTED_MARKER);
            out.extend_from_slice(part(arguments, words.len(), arguments.len()));
        },
    );

    let text = replace_matches(
        &text,
        hello_auth_at,
        |out, start, end, (first, first_end)| {
            out.extend_from_slice(part(&text, start, first));
            mask_word(out, part(&text, first, first_end), &mut count);
            mask_words(out, part(&text, first_end, end), &mut count);
        },
    );

    let text = replace_matches(&text, migrate_auth_at, |out, start, end, found| {
        out.extend_from_slice(part(&text, start, found.first));
        mask_word(out, part(&text, found.first, found.first_end), &mut count);
        let second = part(&text, found.first_end, end);
        if found.auth_end - found.auth_start == 5 {
            mask_words(out, second, &mut count);
        } else {
            out.extend_from_slice(second);
        }
    });

    let text = replace_matches(&text, credential_setting_at, |out, start, end, value| {
        out.extend_from_slice(part(&text, start, value));
        mask_word(out, part(&text, value, end), &mut count);
    });

    (text, count)
}

/// `INNODB_RECORD_DUMP_REGEX` (`/\blen [0-9]+; hex /`): where the row bytes after the first
/// match on the line start.
fn innodb_record_dump_start(line: &[u16]) -> Option<usize> {
    let mut from = 0;
    while let Some(len) = find_ascii(line, from, "len ") {
        if starts_word(line, len) {
            let digits = len + 4;
            let digits_end = skip_while(line, digits, is_ascii_digit);
            if digits_end > digits && starts_at(line, digits_end, "; hex ") {
                return Some(digits_end + 6);
            }
        }
        from = len + 1;
    }
    None
}

/// SHOW ENGINE INNODB STATUS prints the bytes of the rows a deadlocked or waiting transaction
/// locked, one field per line: ` 0: len 4; hex 80000007; asc     ;;`. They are table data (the
/// asc rendering may hold any character, ";" included), so everything after "hex " to the end of
/// the line is masked; the field's number and length stay.
fn mask_innodb_record_dumps(text: &[u16]) -> (Vec<u16>, usize) {
    if find_ascii(text, 0, "; hex ").is_none() {
        return (text.to_vec(), 0);
    }
    let mut out = Vec::with_capacity(text.len());
    let mut count = 0;
    for (number, line) in text.split(|&unit| unit == LF).enumerate() {
        if number > 0 {
            out.push(LF);
        }
        let Some(start) = innodb_record_dump_start(line) else {
            out.extend_from_slice(line);
            continue;
        };
        let rest = part(line, start, line.len());
        if rest.is_empty() || starts_with_ascii(rest, DATABASE_REDACTED_MARKER) {
            out.extend_from_slice(line);
            continue;
        }
        count += 1;
        out.extend_from_slice(part(line, 0, start));
        push_str(&mut out, DATABASE_REDACTED_MARKER);
        if find_ascii(rest, 0, "; asc ").is_some() {
            push_str(&mut out, "; asc ");
            push_str(&mut out, DATABASE_REDACTED_MARKER);
        }
        if ends_with_ascii(rest, ";;") {
            push_str(&mut out, ";;");
        } else if ends_with_ascii(rest, ";") {
            push_str(&mut out, ";");
        }
    }
    (out, count)
}

// ---- Statements in plain text ----------------------------------------------------------------

/// Is the keyword at `index` at the start of a field of plain-text output?
fn is_field_start(line: &[u16], index: usize) -> bool {
    let mut before_index = index;
    let mut spaces = 0;
    let mut saw_tab = false;
    while let Some(unit) = before(line, before_index).filter(|&unit| unit == SPACE || unit == TAB) {
        saw_tab |= unit == TAB;
        spaces += 1;
        before_index -= 1;
    }
    match before(line, before_index) {
        None => true,
        Some(_) if saw_tab || spaces >= 2 => true,
        Some(unit) => matches!(unit, 0x3A | 0x3D | 0x7C | 0x28 | 0x3E | 0x3B | 0x2C),
    }
}

/// `STRING_PREFIX_REGEX` (`/(?:^|[^A-Za-z0-9_$])(?:[EeBbXxNn]|_[A-Za-z0-9]+)$/`) on the window
/// of text Node tests it on: a literal's prefix, E'', B'', X'', N'' or MySQL's _charset''.
fn ends_with_string_prefix(window: &[u16]) -> bool {
    let is_name_unit = |unit: u16| is_regex_word(unit) || unit == DOLLAR;
    let starts_prefix =
        |index: usize| index == 0 || before(window, index).is_some_and(|unit| !is_name_unit(unit));
    let length = window.len();
    if matches!(
        window.last(),
        Some(0x45 | 0x65 | 0x42 | 0x62 | 0x58 | 0x78 | 0x4E | 0x6E)
    ) && starts_prefix(length - 1)
    {
        return true;
    }
    let mut charset = length;
    while charset > 0 && before(window, charset).is_some_and(is_ascii_alphanumeric) {
        charset -= 1;
    }
    charset < length
        && charset > 0
        && before(window, charset) == Some(UNDERSCORE)
        && starts_prefix(charset - 1)
}

/// Could the single quote at `index` open a literal (not an apostrophe inside a word)?
fn is_literal_opening(line: &[u16], index: usize) -> bool {
    if !is_word_char(before(line, index)) {
        return true;
    }
    ends_with_string_prefix(part(line, index.saturating_sub(40), index))
}

/// One line of plain-text output: statements normalized, single-quoted literals masked.
fn mask_text_line(line: &[u16]) -> (Vec<u16>, usize) {
    let mut out = Vec::with_capacity(line.len());
    let mut count = 0;
    let mut index = 0;
    // Right after a statement a column stop cut short: its next clause continues it.
    let mut after_statement = false;
    // Once a double quote does not close, no later one on the line can (see scan_json_string).
    let mut quotes_are_plain = false;
    let first_word = line.iter().position(|&unit| !is_js_space(unit));

    while let Some(unit) = at(line, index) {
        if unit == DQUOTE && !quotes_are_plain {
            let scan = scan_json_string(line, index);
            // A JSON string (normalized already when it held a statement) or a name.
            if scan.closed {
                out.extend_from_slice(part(line, index, scan.end));
                index = scan.end;
                after_statement = false;
                continue;
            }
            quotes_are_plain = true;
        }

        if unit == SQUOTE && is_literal_opening(line, index) {
            let end = scan_single_quoted(line, index);
            if is_closed(line, index, end, SQUOTE) && is_placeholder(part(line, index + 1, end - 1))
            {
                out.extend_from_slice(part(line, index, end));
            } else {
                push_str(&mut out, "'?'");
                count += 1;
            }
            index = end;
            continue;
        }

        if is_word_start(Some(unit)) && !is_word_char(before(line, index)) {
            let keyword = keyword_at(line, index);
            let keyword = keyword.as_str();
            let starts_statement = (STATEMENT_KEYWORDS.contains(&keyword)
                && is_field_start(line, index))
                || (CONTINUATION_KEYWORDS.contains(&keyword)
                    && (first_word == Some(index)
                        || (after_statement && is_field_start(line, index))));

            if starts_statement {
                let lexed = lex_statement(line, index, true);
                out.extend_from_slice(&lexed.out);
                count += lexed.count;
                index = lexed.end.max(index + 1);
                after_statement = true;
                continue;
            }

            let end = skip_while(line, index + 1, |unit| is_word_char(Some(unit)));
            out.extend_from_slice(part(line, index, end));
            index = end;
            after_statement = false;
            continue;
        }

        out.push(unit);
        index += 1;
    }

    (out, count)
}

fn mask_text_lines(text: &[u16]) -> (Vec<u16>, usize) {
    let mut out = Vec::with_capacity(text.len());
    let mut count = 0;
    for (number, line) in text.split(|&unit| unit == LF).enumerate() {
        if number > 0 {
            out.push(LF);
        }
        let (masked, masked_count) = mask_text_line(line);
        out.extend_from_slice(&masked);
        count += masked_count;
    }
    (out, count)
}

// ---- The hook --------------------------------------------------------------------------------

type RedactionPass = fn(&[u16]) -> (Vec<u16>, usize);

/// The passes, in order: credentials first, then JSON, then plain text.
const REDACTION_PASSES: [RedactionPass; 6] = [
    mask_secret_phrases,
    mask_innodb_record_dumps,
    mask_json_credential_settings,
    mask_redis_command_arrays,
    mask_json_statement_strings,
    mask_text_lines,
];

/// The redacted units as text. Node withheld the whole output when normalizing threw; here
/// normalizing cannot fail, and what would stand for it is output that is not text: never passed
/// on either.
fn finish(units: &[u16], count: usize) -> OutputRedaction {
    match String::from_utf16(units) {
        Ok(text) => OutputRedaction {
            text,
            redaction_count: count,
        },
        Err(_) => OutputRedaction {
            text: DATABASE_UNREDACTABLE_OUTPUT.to_string(),
            redaction_count: 1,
        },
    }
}

/// Node's `redactDatabaseOutput`: every statement in a `db` command's output normalized and the
/// credentials and row data database output carries masked. The `db` hook of the resource output
/// redactor; the generic rules run after it.
pub fn redact_database_output(
    _resource_type: AiResourceType,
    _program: &str,
    text: &str,
) -> OutputRedaction {
    if text.is_empty() {
        return OutputRedaction {
            text: String::new(),
            redaction_count: 0,
        };
    }
    let mut units = units_of(text);
    let mut count = 0;
    for pass in REDACTION_PASSES {
        let (masked, masked_count) = pass(&units);
        units = masked;
        count += masked_count;
    }
    finish(&units, count)
}
