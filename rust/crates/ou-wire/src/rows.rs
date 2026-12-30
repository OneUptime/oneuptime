//! Rows as lines of JSON (ClickHouse's `JSONEachRow`), which is how telemetry is kept in the
//! write-ahead log, inserted, and posted to a telemetry writer.
//!
//! On that way its rows are looked at several times: to count them, for their time, for their
//! project. Each time is short, since what is looked for stands at the beginning of a row, and a
//! row is read no further than there.

use memchr::memchr_iter;
use std::borrow::Cow;

/// The rows of `ndjson`: its lines that hold anything, without the space around them.
pub fn ndjson_rows(ndjson: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut from = 0;
    memchr_iter(b'\n', ndjson)
        .chain(std::iter::once(ndjson.len()))
        .map(move |to| {
            let line = &ndjson[from..to];
            from = to + 1;
            line.trim_ascii()
        })
        .filter(|row| !row.is_empty())
}

/// The text of the field `name` of `row`: of its own field, not of one further inside. The row is
/// read no further than there. `None` when the field holds no text, and for what is no JSON object
/// up to there, or does not end as one.
pub fn text_of_row<'a>(row: &'a [u8], name: &str) -> Option<Cow<'a, str>> {
    if !row.starts_with(b"{") || !row.ends_with(b"}") {
        return None;
    }
    let mut at = 0;
    loop {
        // Behind the `{`, or the comma of the last field.
        at = after_space(row, at + 1);
        let field = Text::at(row, at)?;
        at = after_space(row, field.end);
        if row.get(at) != Some(&b':') {
            return None;
        }
        at = after_space(row, at + 1);
        if field.is(name) {
            return Text::at(row, at)?.read();
        }
        at = after_space(row, end_of_value(row, at)?);
        if row.get(at) != Some(&b',') {
            return None;
        }
    }
}

/// Where what is not space begins, from `at` on.
fn after_space(row: &[u8], at: usize) -> usize {
    let is_space = |byte: &&u8| matches!(byte, b' ' | b'\t' | b'\r' | b'\n');
    at + row.iter().skip(at).take_while(is_space).count()
}

/// Where the value ends that begins at `at`.
fn end_of_value(row: &[u8], mut at: usize) -> Option<usize> {
    let is_scalar = !matches!(row.get(at)?, b'{' | b'[' | b'"');
    if is_scalar {
        let is_over = |byte: &u8| matches!(byte, b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n');
        return Some(at + row[at..].iter().position(is_over)?);
    }
    let mut depth = 0_usize;
    loop {
        match row.get(at)? {
            b'"' => at = Text::at(row, at)?.end,
            b'{' | b'[' => {
                depth += 1;
                at += 1;
            }
            b'}' | b']' => {
                depth -= 1;
                at += 1;
            }
            _ => at += 1,
        }
        if depth == 0 {
            return Some(at);
        }
    }
}

/// A text of a row, as it is written.
struct Text<'a> {
    /// It, with the quotes around it.
    written: &'a [u8],
    has_escape: bool,
    /// Where it ends.
    end: usize,
}

impl<'a> Text<'a> {
    /// The one that begins at `at`. `None` when none does, or it does not end.
    fn at(row: &'a [u8], at: usize) -> Option<Self> {
        if row.get(at) != Some(&b'"') {
            return None;
        }
        let mut has_escape = false;
        let mut to = at + 1;
        loop {
            match row.get(to)? {
                b'"' => break,
                b'\\' => {
                    has_escape = true;
                    to += 2;
                }
                _ => to += 1,
            }
        }
        Some(Self {
            written: &row[at..=to],
            has_escape,
            end: to + 1,
        })
    }

    /// What it says.
    fn read(&self) -> Option<Cow<'a, str>> {
        if self.has_escape {
            return serde_json::from_slice(self.written).ok().map(Cow::Owned);
        }
        let text = &self.written[1..self.written.len() - 1];
        std::str::from_utf8(text).ok().map(Cow::Borrowed)
    }

    fn is(&self, text: &str) -> bool {
        if self.has_escape {
            return self.read().is_some_and(|read| read == text);
        }
        self.written[1..self.written.len() - 1] == *text.as_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn the_rows_are_the_lines_that_hold_anything() {
        for ndjson in ["", "\n", " \n\r\n\t\n\n "] {
            assert_eq!(ndjson_rows(ndjson.as_bytes()).count(), 0, "{ndjson:?}");
        }
        let both: [&[u8]; 2] = [br#"{"a":1}"#, br#"{"b":"c d"}"#];
        for ndjson in [
            "{\"a\":1}\n{\"b\":\"c d\"}",
            "{\"a\":1}\n{\"b\":\"c d\"}\n",
            "\n\n  {\"a\":1}\r\n \n\t{\"b\":\"c d\"}  \n\n",
        ] {
            let rows: Vec<_> = ndjson_rows(ndjson.as_bytes()).collect();
            assert_eq!(rows, both, "{ndjson:?}");
        }
    }

    #[test]
    fn a_field_says_what_it_says_to_who_reads_the_whole_row() -> Result<(), serde_json::Error> {
        for row in [
            r#"{"_id":"1","time":"2026-06-15 08:30:00.000000000","projectId":"shop"}"#,
            r#"{"body":"nested \"time\":\"1970\"}","attributes":{"time":"1980"},"time":"2026"}"#,
            r#"{"links":[{"time":"]}"},[["}"]],{},[]],"events":[],"none":{},"time":"2026"}"#,
            r#"{"a\\":"\\","a\"":"\\\"","time":"2026\u002d06 \u00e9 \"x\" é","é":"\ud83d\ude00"}"#,
            r#"{"t\u0069me":"2026","time2":"2027"}"#,
            r#"{ "n" : -1.5e3 , "is" : true,"no":false, "none" : null , "time" : "2026" }"#,
            "{\t\"n\":\r1,\"at\":[ 1 , \"2\" ],\"time\":\"2026\"\r}",
            r#"{"time":"","text":"not empty"}"#,
            r#"{"time":7,"projectId":null}"#,
            r#"{"time":["2026"],"projectId":{"projectId":"shop"}}"#,
            "{}",
        ] {
            let read: Value = serde_json::from_str(row)?;
            let names = read
                .as_object()
                .into_iter()
                .flat_map(|fields| fields.keys());
            for name in names.map(String::as_str).chain(["time", "missing", ""]) {
                let says = read.get(name).and_then(Value::as_str);
                assert_eq!(
                    text_of_row(row.as_bytes(), name).as_deref(),
                    says,
                    "{name} of {row}"
                );
                // Cut short, it says that or nothing.
                for end in 0..row.len() {
                    let cut = text_of_row(&row.as_bytes()[..end], name);
                    assert!(
                        cut.is_none() || cut.as_deref() == says,
                        "{name} of {row} up to {end}"
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn a_row_is_read_no_further_than_the_field_and_what_is_no_row_says_nothing() {
        let says = |row: &'static str| text_of_row(row.as_bytes(), "time");
        assert_eq!(
            says(r#"{"time":"2026",and nobody reads this}"#).as_deref(),
            Some("2026")
        );
        for row in [
            "",
            "{",
            "}",
            "[]",
            "null",
            "not a row",
            r#"[{"time":"2026"}]"#,
            r#"{"time":"2026""#,
            r#"{"time":"2026"},"#,
            r#"{"time":"2026}"#,
            r#"{"time"}"#,
            r#"{"time":}"#,
            r#"{"time" "2026"}"#,
            r#"{time:"2026"}"#,
            r#"{"a":1 "time":"2026"}"#,
            r#"{"a":,"time":2026}"#,
            r#"{"a":]"time":"2026"}"#,
            r#"{"a":{"b":[}]},"time"}"#,
            r#"{"time":"\u00"}"#,
        ] {
            assert_eq!(says(row), None, "{row}");
        }
        assert_eq!(text_of_row(b"{\"time\":\"\xff\"}", "time"), None);
    }
}
