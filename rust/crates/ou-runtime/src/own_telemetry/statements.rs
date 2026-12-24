//! What a span says of an SQL statement: the table it is about, and its text without the values.

use crate::app_metrics::database::{
    find_top_level, operation_in, read_word, scanned, skip_insignificant, skip_quoted,
};

/// The most characters of a statement that a span holds.
const LONGEST_TEXT: usize = 2_000;
/// The most bytes of a table's name, with its schema.
const LONGEST_NAME: usize = 256;

/// The table that `sql` reads or writes first, with its schema when it is there, and without
/// quotes. Of a query that reads a query in parentheses, it is that one's.
pub(super) fn table_of_statement(sql: &str) -> Option<String> {
    let (text, mut pos) = (scanned(sql), 0);
    let bytes = text.as_bytes();
    match operation_in(bytes, &mut pos) {
        "SELECT" | "DELETE" => loop {
            find_word(bytes, &mut pos, "FROM")?;
            skip_insignificant(bytes, &mut pos, false);
            if bytes.get(pos) != Some(&b'(') {
                break;
            }
            pos += 1;
        },
        "INSERT" | "MERGE" => find_word(bytes, &mut pos, "INTO")?,
        "UPDATE" => {
            skip_insignificant(bytes, &mut pos, false);
            let mut after = pos;
            if read_word(bytes, &mut after).is_some_and(|word| word.eq_ignore_ascii_case("ONLY")) {
                pos = after;
            }
        }
        _ => return None,
    }
    skip_insignificant(bytes, &mut pos, false);
    let mut names: Vec<&str> = Vec::new();
    loop {
        let start = pos;
        let name = match bytes.get(pos) {
            Some(&quote @ (b'"' | b'`')) => {
                skip_quoted(bytes, &mut pos, quote);
                text.get(start + 1..pos.saturating_sub(1))?
            }
            _ => {
                pos += name_length(&bytes[pos..]);
                &text[start..pos]
            }
        };
        if !name.is_empty() {
            names.push(name);
        }
        if name.is_empty() || bytes.get(pos) != Some(&b'.') {
            break;
        }
        pos += 1;
    }
    let name = names.join(".");
    (!name.is_empty() && name.len() <= LONGEST_NAME).then_some(name)
}

/// `sql` with a `?` in place of each value that is written in it, and without its comments: whole,
/// or its start and its end.
pub(super) fn text_of_statement(sql: &str) -> String {
    let (sql, mut pos) = (scanned(sql), 0);
    let bytes = sql.as_bytes();
    let mut text = String::new();
    while pos < bytes.len() {
        let start = pos;
        skip_insignificant(bytes, &mut pos, false);
        if pos > start {
            text.push(' ');
            continue;
        }
        let is_value = match bytes[pos] {
            quote @ (b'\'' | b'"' | b'`') => {
                skip_quoted(bytes, &mut pos, quote);
                quote == b'\''
            }
            b'$' if !bytes.get(pos + 1).is_some_and(u8::is_ascii_digit) => {
                pos = end_of_dollar_quoted(sql, pos);
                pos > start + 1
            }
            first => {
                pos += name_length(&bytes[pos..]);
                let is_number = first.is_ascii_digit();
                if is_number && bytes.get(pos) == Some(&b'.') {
                    pos += 1 + name_length(&bytes[pos + 1..]);
                }
                is_number
            }
        };
        if pos == start {
            pos += sql[pos..].chars().next().map_or(1, char::len_utf8);
        }
        text.push_str(if is_value { "?" } else { &sql[start..pos] });
    }
    let text = text.trim();
    let length = text.chars().count();
    if length <= LONGEST_TEXT {
        return text.to_string();
    }
    let kept = LONGEST_TEXT / 2;
    let start = text.chars().take(kept);
    let end = text.chars().skip(length - kept);
    start.chain(" … ".chars()).chain(end).collect()
}

/// Where the text ends that begins with a `$tag$` at `pos`: behind the next one, or with the
/// statement. Behind the `$` when it is none.
fn end_of_dollar_quoted(sql: &str, pos: usize) -> usize {
    let after = &sql[pos + 1..];
    let tag = after.find(|letter: char| !(letter.is_ascii_alphabetic() || letter == '_'));
    let Some(tag) = tag.filter(|end| after[*end..].starts_with('$')) else {
        return pos + 1;
    };
    let (mark, text) = (&sql[pos..pos + tag + 2], &after[tag + 1..]);
    let begins = pos + tag + 2;
    text.find(mark)
        .map_or(sql.len(), |end| begins + end + mark.len())
}

/// Moves `pos` behind the next `word` that is not in quotes, a comment or parentheses.
fn find_word(bytes: &[u8], pos: &mut usize, word: &str) -> Option<()> {
    find_top_level(bytes, pos, |found| {
        found.eq_ignore_ascii_case(word).then_some(())
    })
}

/// How many bytes of a name, a number or a `$1` `bytes` begin with.
fn name_length(bytes: &[u8]) -> usize {
    let is_of_name = |byte: &u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$');
    bytes.iter().take_while(|byte| is_of_name(byte)).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_of_a_statement_is_the_one_it_reads_or_writes_first() {
        for (sql, table) in [
            (
                r#"SELECT "a", (SELECT 1 FROM b) FROM "Incident" i"#,
                "Incident",
            ),
            (
                "SELECT x FROM oneuptime.`LogItemV2` FINAL",
                "oneuptime.LogItemV2",
            ),
            ("SELECT s FROM ( SELECT count() AS s FROM Span )", "Span"),
            (
                r#"WITH due AS (SELECT 1) UPDATE ONLY "ou_jobs" SET a = 1"#,
                "ou_jobs",
            ),
            (
                r#"DELETE FROM public."Alert" WHERE 'from x' = $1"#,
                "public.Alert",
            ),
            (
                "/* from y */ INSERT INTO MetricItem (a) VALUES (1)",
                "MetricItem",
            ),
        ] {
            assert_eq!(table_of_statement(sql).as_deref(), Some(table), "{sql}");
        }
        for sql in [
            "BEGIN",
            "SELECT 1",
            "SELECT 1 FROM",
            "UPDATE",
            "DROP TABLE a",
        ] {
            assert_eq!(table_of_statement(sql), None, "{sql}");
        }
        let long = format!("SELECT 1 FROM {}", "a".repeat(LONGEST_NAME + 1));
        assert_eq!(table_of_statement(&long), None);
    }

    #[test]
    fn the_text_of_a_statement_has_no_values() {
        for (sql, text) in [
            (
                "SELECT \"it's\", a1 FROM t\n   WHERE b = 'it''s \\' é' AND c > 1.5e3 -- why\n  LIMIT $2",
                "SELECT \"it's\", a1 FROM t WHERE b = ? AND c > ? LIMIT $2",
            ),
            (
                "SELECT {p0:String}, toDateTime64({p1:Int64}, 9) /* é */ FROM `t`",
                "SELECT {p0:String}, toDateTime64({p1:Int64}, ?) FROM `t`",
            ),
            ("DO $do$ SELECT $$a$$ $do$; SELECT 'b", "DO ?; SELECT ?"),
            ("SELECT $$never ends", "SELECT ?"),
            ("SELECT é, $ FROM t", "SELECT é, $ FROM t"),
        ] {
            assert_eq!(text_of_statement(sql), text, "{sql}");
        }
        let long = format!("SELECT {} FROM t", "é, ".repeat(2_000));
        let text = text_of_statement(&long);
        assert_eq!(text.chars().count(), LONGEST_TEXT + 3);
        assert!(text.starts_with("SELECT é") && text.ends_with("é, FROM t"));
    }
}
