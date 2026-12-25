//! `JSON.parse` and `JSON.stringify` as JavaScript runs them, for the journal hook, which writes
//! a record back exactly as Node wrote it: members in `Object.keys` order (integer keys first),
//! numbers as JavaScript prints them, strings escaped as `JSON.stringify` escapes them.

use ou_config::each_key_once;

/// A parsed JSON value. An object keeps its members in insertion order; a repeated key keeps its
/// first place and its last value, as `JSON.parse` does.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum JsonValue {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

struct Parser<'a> {
    bytes: &'a [u8],
    text: &'a str,
    index: usize,
}

impl Parser<'_> {
    fn skip_space(&mut self) {
        while matches!(
            self.bytes.get(self.index),
            Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r')
        ) {
            self.index += 1;
        }
    }

    fn literal(&mut self, word: &str, value: JsonValue) -> Option<JsonValue> {
        if self.text.get(self.index..)?.starts_with(word) {
            self.index += word.len();
            Some(value)
        } else {
            None
        }
    }

    fn value(&mut self, depth: usize) -> Option<JsonValue> {
        if depth > 512 {
            return None;
        }
        self.skip_space();
        match self.bytes.get(self.index)? {
            b'{' => self.object(depth),
            b'[' => self.array(depth),
            b'"' => self.string().map(JsonValue::String),
            b't' => self.literal("true", JsonValue::Bool(true)),
            b'f' => self.literal("false", JsonValue::Bool(false)),
            b'n' => self.literal("null", JsonValue::Null),
            _ => self.number(),
        }
    }

    fn object(&mut self, depth: usize) -> Option<JsonValue> {
        self.index += 1;
        let mut members = Vec::new();
        self.skip_space();
        if self.bytes.get(self.index) == Some(&b'}') {
            self.index += 1;
            return Some(JsonValue::Object(members));
        }
        loop {
            self.skip_space();
            if self.bytes.get(self.index) != Some(&b'"') {
                return None;
            }
            let key = self.string()?;
            self.skip_space();
            if self.bytes.get(self.index) != Some(&b':') {
                return None;
            }
            self.index += 1;
            members.push((key, self.value(depth + 1)?));
            self.skip_space();
            match self.bytes.get(self.index)? {
                b',' => self.index += 1,
                b'}' => {
                    self.index += 1;
                    return Some(JsonValue::Object(each_key_once(members)));
                }
                _ => return None,
            }
        }
    }

    fn array(&mut self, depth: usize) -> Option<JsonValue> {
        self.index += 1;
        let mut items = Vec::new();
        self.skip_space();
        if self.bytes.get(self.index) == Some(&b']') {
            self.index += 1;
            return Some(JsonValue::Array(items));
        }
        loop {
            items.push(self.value(depth + 1)?);
            self.skip_space();
            match self.bytes.get(self.index)? {
                b',' => self.index += 1,
                b']' => {
                    self.index += 1;
                    return Some(JsonValue::Array(items));
                }
                _ => return None,
            }
        }
    }

    fn hex4(&mut self) -> Option<u32> {
        let hex = self.text.get(self.index..self.index + 4)?;
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        self.index += 4;
        u32::from_str_radix(hex, 16).ok()
    }

    fn string(&mut self) -> Option<String> {
        self.index += 1;
        let mut out = String::new();
        loop {
            let c = self.text.get(self.index..)?.chars().next()?;
            match c {
                '"' => {
                    self.index += 1;
                    return Some(out);
                }
                '\\' => {
                    self.index += 1;
                    let escape = *self.bytes.get(self.index)?;
                    self.index += 1;
                    match escape {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let unit = self.hex4()?;
                            if (0xD800..0xDC00).contains(&unit)
                                && self.text.get(self.index..)?.starts_with("\\u")
                            {
                                self.index += 2;
                                let low = self.hex4()?;
                                if !(0xDC00..0xE000).contains(&low) {
                                    // A lone surrogate: Rust strings cannot hold one.
                                    return None;
                                }
                                let combined = 0x10000 + ((unit - 0xD800) << 10) + (low - 0xDC00);
                                out.push(char::from_u32(combined)?);
                            } else {
                                out.push(char::from_u32(unit)?);
                            }
                        }
                        _ => return None,
                    }
                }
                c if (c as u32) < 0x20 => return None,
                c => {
                    out.push(c);
                    self.index += c.len_utf8();
                }
            }
        }
    }

    fn number(&mut self) -> Option<JsonValue> {
        let start = self.index;
        if self.bytes.get(self.index) == Some(&b'-') {
            self.index += 1;
        }
        match self.bytes.get(self.index)? {
            b'0' => self.index += 1,
            b'1'..=b'9' => {
                while self.bytes.get(self.index).is_some_and(u8::is_ascii_digit) {
                    self.index += 1;
                }
            }
            _ => return None,
        }
        if self.bytes.get(self.index) == Some(&b'.') {
            self.index += 1;
            if !self.bytes.get(self.index).is_some_and(u8::is_ascii_digit) {
                return None;
            }
            while self.bytes.get(self.index).is_some_and(u8::is_ascii_digit) {
                self.index += 1;
            }
        }
        if matches!(self.bytes.get(self.index), Some(b'e') | Some(b'E')) {
            self.index += 1;
            if matches!(self.bytes.get(self.index), Some(b'+') | Some(b'-')) {
                self.index += 1;
            }
            if !self.bytes.get(self.index).is_some_and(u8::is_ascii_digit) {
                return None;
            }
            while self.bytes.get(self.index).is_some_and(u8::is_ascii_digit) {
                self.index += 1;
            }
        }
        self.text
            .get(start..self.index)?
            .parse::<f64>()
            .ok()
            .map(JsonValue::Number)
    }
}

/// `JSON.parse(text)`, or `None` where it would throw.
pub(crate) fn parse(text: &str) -> Option<JsonValue> {
    let mut parser = Parser {
        bytes: text.as_bytes(),
        text,
        index: 0,
    };
    let value = parser.value(0)?;
    parser.skip_space();
    (parser.index == text.len()).then_some(value)
}

/// A number as JavaScript's `Number.prototype.toString` writes it.
pub(crate) fn number_to_string(value: f64) -> String {
    if !value.is_finite() {
        return "null".to_string();
    }
    if value == 0.0 {
        return "0".to_string();
    }
    let sign = if value < 0.0 { "-" } else { "" };
    let scientific = format!("{:e}", value.abs());
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let exponent: i64 = exponent.parse().unwrap_or(0);
    let k = digits.len() as i64;
    let n = exponent + 1;
    let body = if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        let (whole, fraction) = digits.split_at(n as usize);
        format!("{whole}.{fraction}")
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let exponent_sign = if n >= 1 { "+" } else { "-" };
        let (first, rest) = digits.split_at(1);
        if rest.is_empty() {
            format!("{first}e{exponent_sign}{}", (n - 1).abs())
        } else {
            format!("{first}.{rest}e{exponent_sign}{}", (n - 1).abs())
        }
    };
    format!("{sign}{body}")
}

/// A string as `JSON.stringify` writes it.
fn quote(text: &str, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Whether `key` is an array index, which `Object.keys` lists first, in numeric order.
fn array_index(key: &str) -> Option<u64> {
    if key.is_empty() || (key.len() > 1 && key.starts_with('0')) {
        return None;
    }
    if !key.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    key.parse::<u64>()
        .ok()
        .filter(|index| *index < 4_294_967_295)
}

fn write(value: &JsonValue, out: &mut String) {
    match value {
        JsonValue::Null => out.push_str("null"),
        JsonValue::Bool(true) => out.push_str("true"),
        JsonValue::Bool(false) => out.push_str("false"),
        JsonValue::Number(number) => out.push_str(&number_to_string(*number)),
        JsonValue::String(text) => quote(text, out),
        JsonValue::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write(item, out);
            }
            out.push(']');
        }
        JsonValue::Object(members) => {
            let mut ordered: Vec<&(String, JsonValue)> = members
                .iter()
                .filter(|(key, _)| array_index(key).is_some())
                .collect();
            ordered.sort_by_key(|(key, _)| array_index(key));
            ordered.extend(members.iter().filter(|(key, _)| array_index(key).is_none()));
            out.push('{');
            for (index, (key, member)) in ordered.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                quote(key, out);
                out.push(':');
                write(member, out);
            }
            out.push('}');
        }
    }
}

/// `JSON.stringify(value)`.
pub(crate) fn stringify(value: &JsonValue) -> String {
    let mut out = String::new();
    write(value, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_print_as_javascript_prints_them() {
        for (value, printed) in [
            (1.0, "1"),
            (1.5, "1.5"),
            (100.0, "100"),
            (1e21, "1e+21"),
            (1.5e21, "1.5e+21"),
            (1e-7, "1e-7"),
            (0.000001, "0.000001"),
            (-0.0, "0"),
            (123456789012345680000.0, "123456789012345680000"),
        ] {
            assert_eq!(number_to_string(value), printed);
        }
    }

    /// A key written twice keeps its first place and its last value. Compared one by one, the many
    /// would take longer than a test may.
    #[test]
    fn a_record_of_many_members_is_read_in_a_time_in_line_with_their_number() {
        let twice = parse(r#"{"b":1,"a":2,"b":3}"#);
        assert_eq!(
            twice.as_ref().map(stringify).as_deref(),
            Some(r#"{"b":3,"a":2}"#)
        );

        let member = |n: usize| format!(r#""member-{n}":{n}"#);
        let members = (0..300_000).map(member).collect::<Vec<_>>().join(",");
        let text = format!("{{{members}}}");
        let written_again = parse(&text).as_ref().map(stringify);
        assert!(written_again == Some(text));
    }

    #[test]
    fn a_record_as_deep_as_one_is_read_fits_a_servers_stack() -> std::io::Result<()> {
        for (open, close) in [("[", "]"), (r#"{"a":"#, "}")] {
            let text = format!("{}1{}", open.repeat(512), close.repeat(512));
            let read = text.clone();
            let work = move || parse(&read).as_ref().map(stringify);
            let thread = std::thread::Builder::new().stack_size(2 * 1024 * 1024);
            match thread.spawn(work)?.join() {
                Ok(written) => assert_eq!(written, Some(text)),
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
        Ok(())
    }

    #[test]
    fn a_record_is_written_back_as_json_stringify_writes_it() {
        let parsed = parse(r#" {"b": "xé\/", "2": 1.50, "a": [true, null], "b": "y\u0001"} "#);
        let written = parsed.as_ref().map(stringify);
        assert_eq!(
            written.as_deref(),
            Some(r#"{"2":1.5,"b":"y\u0001","a":[true,null]}"#)
        );
        assert_eq!(parse("{\"a\":1,}"), None);
    }
}
