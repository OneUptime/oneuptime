//! JSON5: JSON as people write it, with comments, single quotes, keys without quotes and
//! trailing commas. An API monitor's request body may be written in it: what saves the monitor
//! and the probe that sends the body read it here, so both take the same bodies.

use indexmap::IndexMap;
use serde_json::Value;

/// How deep lists and objects may be nested.
const MAX_DEPTH: usize = 128;

struct Json5Parser<'a> {
    src: &'a str,
    pos: usize,
    depth: usize,
}

/// The value a JSON5 text writes, and the JSON for it, whose fields are in the order they are
/// written in. Or why it writes none.
pub fn parse(input: &str) -> Result<(Value, String), String> {
    let mut parser = Json5Parser {
        src: input,
        pos: 0,
        depth: 0,
    };
    parser.skip_ws_and_comments()?;
    let json = parser.parse_value()?;
    parser.skip_ws_and_comments()?;
    if parser.pos != parser.src.len() {
        return Err("Unexpected trailing characters in JSON5 input".to_string());
    }
    let value = serde_json::from_str(&json).map_err(|error| error.to_string())?;
    Ok((value, json))
}

impl<'a> Json5Parser<'a> {
    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn skip_ws_and_comments(&mut self) -> Result<(), String> {
        loop {
            while let Some(ch) = self.peek() {
                if ch.is_whitespace() || ch == '\u{FEFF}' || ch == '\u{2028}' || ch == '\u{2029}' {
                    self.bump();
                } else {
                    break;
                }
            }
            if self.rest().starts_with("//") {
                self.pos += 2;
                while let Some(ch) = self.bump() {
                    if matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}') {
                        break;
                    }
                }
                continue;
            }
            if self.rest().starts_with("/*") {
                self.pos += 2;
                let Some(end_rel) = self.rest().find("*/") else {
                    return Err("Unterminated block comment in JSON5".to_string());
                };
                self.pos += end_rel + 2;
                continue;
            }
            break;
        }
        Ok(())
    }

    /// The JSON of the value that comes next.
    fn parse_value(&mut self) -> Result<String, String> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("JSON5 nesting depth exceeded".to_string());
        }
        let res = match self.peek() {
            Some('{') => self.parse_object(),
            Some('[') => self.parse_array(),
            Some('"' | '\'') => self
                .parse_string()
                .map(|text| Value::String(text).to_string()),
            Some('t') if self.rest().starts_with("true") => {
                self.pos += 4;
                Ok("true".to_string())
            }
            Some('f') if self.rest().starts_with("false") => {
                self.pos += 5;
                Ok("false".to_string())
            }
            Some('n') if self.rest().starts_with("null") => {
                self.pos += 4;
                Ok("null".to_string())
            }
            Some('+' | '-' | '.' | '0'..='9') => self.parse_number(),
            _ => Err("Unexpected token in JSON5".to_string()),
        };
        self.depth -= 1;
        res
    }

    fn parse_object(&mut self) -> Result<String, String> {
        self.bump(); // '{'
        self.skip_ws_and_comments()?;
        let mut fields: IndexMap<String, String> = IndexMap::new();
        if self.peek() == Some('}') {
            self.bump();
            return Ok("{}".to_string());
        }
        loop {
            self.skip_ws_and_comments()?;
            if self.peek() == Some('}') {
                self.bump();
                break;
            }
            let key = match self.peek() {
                Some('"' | '\'') => self.parse_string()?,
                _ => self.parse_identifier()?,
            };
            self.skip_ws_and_comments()?;
            if self.bump() != Some(':') {
                return Err("Expected ':' after object key in JSON5".to_string());
            }
            self.skip_ws_and_comments()?;
            let val = self.parse_value()?;
            fields.insert(key, val);
            self.skip_ws_and_comments()?;
            match self.peek() {
                Some(',') => {
                    self.bump();
                    self.skip_ws_and_comments()?;
                    if self.peek() == Some('}') {
                        self.bump();
                        break;
                    }
                }
                Some('}') => {
                    self.bump();
                    break;
                }
                _ => return Err("Expected ',' or '}' in JSON5 object".to_string()),
            }
        }
        let fields: Vec<String> = fields
            .into_iter()
            .map(|(key, value)| format!("{}:{value}", Value::String(key)))
            .collect();
        Ok(format!("{{{}}}", fields.join(",")))
    }

    fn parse_array(&mut self) -> Result<String, String> {
        self.bump(); // '['
        self.skip_ws_and_comments()?;
        let mut items = Vec::new();
        if self.peek() == Some(']') {
            self.bump();
            return Ok("[]".to_string());
        }
        loop {
            self.skip_ws_and_comments()?;
            if self.peek() == Some(']') {
                self.bump();
                break;
            }
            items.push(self.parse_value()?);
            self.skip_ws_and_comments()?;
            match self.peek() {
                Some(',') => {
                    self.bump();
                    self.skip_ws_and_comments()?;
                    if self.peek() == Some(']') {
                        self.bump();
                        break;
                    }
                }
                Some(']') => {
                    self.bump();
                    break;
                }
                _ => return Err("Expected ',' or ']' in JSON5 array".to_string()),
            }
        }
        Ok(format!("[{}]", items.join(",")))
    }

    fn parse_identifier(&mut self) -> Result<String, String> {
        let mut ident = String::new();
        let Some(first) = self.peek() else {
            return Err("Expected identifier key in JSON5 object".to_string());
        };
        if !(first.is_alphabetic() || first == '_' || first == '$') {
            return Err("Invalid unquoted key in JSON5 object".to_string());
        }
        while let Some(ch) = self.peek() {
            if ch.is_alphanumeric() || ch == '_' || ch == '$' {
                ident.push(ch);
                self.bump();
            } else {
                break;
            }
        }
        Ok(ident)
    }

    fn parse_hex_digits(&mut self, count: usize) -> Result<u32, String> {
        let mut val = 0u32;
        for _ in 0..count {
            let ch = self
                .bump()
                .ok_or_else(|| "Truncated hex escape in JSON5 string".to_string())?;
            let digit = ch
                .to_digit(16)
                .ok_or_else(|| "Invalid hex digit in JSON5 escape".to_string())?;
            val = (val << 4) | digit;
        }
        Ok(val)
    }

    fn parse_string(&mut self) -> Result<String, String> {
        let quote = self
            .bump()
            .ok_or_else(|| "Expected string opening quote".to_string())?;
        let mut out = String::new();
        while let Some(ch) = self.bump() {
            if ch == quote {
                return Ok(out);
            }
            if ch == '\\' {
                let esc = self
                    .bump()
                    .ok_or_else(|| "Unterminated escape in JSON5 string".to_string())?;
                match esc {
                    '\\' => out.push('\\'),
                    '"' => out.push('"'),
                    '\'' => out.push('\''),
                    '/' => out.push('/'),
                    'b' => out.push('\u{0008}'),
                    'f' => out.push('\u{000C}'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    'v' => out.push('\u{000B}'),
                    '0' => out.push('\0'),
                    '\n' | '\u{2028}' | '\u{2029}' => {
                        // JSON5 line continuation
                    }
                    '\r' => {
                        if self.peek() == Some('\n') {
                            self.bump();
                        }
                    }
                    'x' => {
                        let code = self.parse_hex_digits(2)?;
                        if let Some(c) = char::from_u32(code) {
                            out.push(c);
                        }
                    }
                    'u' => {
                        let code = self.parse_hex_digits(4)?;
                        if (0xD800..=0xDBFF).contains(&code) && self.rest().starts_with("\\u") {
                            self.pos += 2;
                            let low = self.parse_hex_digits(4)?;
                            if (0xDC00..=0xDFFF).contains(&low) {
                                let combined = 0x10000 + (((code - 0xD800) << 10) | (low - 0xDC00));
                                let c = char::from_u32(combined)
                                    .ok_or_else(|| "Invalid surrogate pair in JSON5".to_string())?;
                                out.push(c);
                            } else {
                                return Err("Invalid low surrogate in JSON5".to_string());
                            }
                        } else {
                            let c = char::from_u32(code)
                                .ok_or_else(|| "Invalid unicode escape in JSON5".to_string())?;
                            out.push(c);
                        }
                    }
                    other => out.push(other),
                }
            } else if ch == '\n' || ch == '\r' {
                return Err("Unescaped newline in JSON5 string".to_string());
            } else {
                out.push(ch);
            }
        }
        Err("Unterminated string in JSON5".to_string())
    }

    /// The number that comes next, as JSON has it: a hexadecimal one in decimal, and any other as
    /// it is written, without a `+` before it and with a digit on each side of its point.
    fn parse_number(&mut self) -> Result<String, String> {
        let sign = if self.peek() == Some('-') { "-" } else { "" };
        if matches!(self.peek(), Some('+' | '-')) {
            self.bump();
        }
        if self.rest().starts_with("0x") || self.rest().starts_with("0X") {
            self.pos += 2;
            let digits = self.take_digits(|c| c.is_ascii_hexdigit());
            if digits.is_empty() {
                return Err("Invalid hex literal in JSON5".to_string());
            }
            let number = u64::from_str_radix(digits, 16)
                .map_err(|_| "Hex literal overflow in JSON5".to_string())?;
            return Ok(format!("{sign}{number}"));
        }

        let whole = self.take_digits(|c| c.is_ascii_digit());
        let mut number = match whole.trim_start_matches('0') {
            "" => format!("{sign}0"),
            whole => format!("{sign}{whole}"),
        };
        if self.peek() == Some('.') {
            self.bump();
            let fraction = self.take_digits(|c| c.is_ascii_digit());
            if whole.is_empty() && fraction.is_empty() {
                return Err("Invalid number in JSON5".to_string());
            }
            number.push('.');
            number.push_str(if fraction.is_empty() { "0" } else { fraction });
        } else if whole.is_empty() {
            return Err("Invalid number in JSON5".to_string());
        }
        if let Some(times @ ('e' | 'E')) = self.peek() {
            self.bump();
            number.push(times);
            if let Some(sign @ ('+' | '-')) = self.peek() {
                self.bump();
                number.push(sign);
            }
            let power = self.take_digits(|c| c.is_ascii_digit());
            if power.is_empty() {
                return Err("Missing exponent digits in JSON5 number".to_string());
            }
            number.push_str(power);
        }
        if number.parse().is_ok_and(f64::is_finite) {
            Ok(number)
        } else {
            Err("Non-finite number in JSON5".to_string())
        }
    }

    /// The characters that come next and are digits.
    fn take_digits(&mut self, is_digit: impl Fn(char) -> bool) -> &'a str {
        let rest = self.rest();
        let end = rest.find(|c: char| !is_digit(c)).unwrap_or(rest.len());
        let digits = &rest[..end];
        self.pos += digits.len();
        digits
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Number;

    #[test]
    fn every_kind_of_value_is_read_and_a_broken_text_is_refused() -> Result<(), String> {
        let doc = "\u{FEFF}// line comment\n/* block comment */\n{\n  unquoted_key: 'single\\x41\\u0042\\uD83D\\uDE00\\b\\f\\n\\r\\t\\v\\0\\\\\\\"\\'\\/\\z\\\ncont\\\r\n2',\n  $dollar: [ +42, -42, 0xFF, -0x10, .5, 5., 1e+3, 1E-2, true, false, null, ],\n  \"nested\": {},\n  'arr': [],\n}";
        let (parsed, _) = parse(doc)?;
        assert_eq!(parsed["$dollar"][0], Value::Number(Number::from(42)));
        assert_eq!(parsed["$dollar"][2], Value::Number(Number::from(255)));
        assert_eq!(parsed["$dollar"][3], Value::Number(Number::from(-16)));
        assert_eq!(parsed["$dollar"][8], Value::Bool(true));
        assert_eq!(parsed["$dollar"][9], Value::Bool(false));
        assert_eq!(parsed["$dollar"][10], Value::Null);
        assert!(parsed["unquoted_key"]
            .as_str()
            .is_some_and(|s| s.contains("AB") && s.contains("cont2")));

        // As JSON, with its fields in the order they are written in, each once.
        let (_, json) = parse("{b: 1.5, 'a\"': {d: 'x\\n', c: [+1, null,]}, b: 0x10, e: {}}")?;
        assert_eq!(json, r#"{"b":16,"a\"":{"d":"x\n","c":[1,null]},"e":{}}"#);

        // #20705: with its numbers as they are written.
        let (_, json) = parse(
            "[+1.50, .5, 5., 5.e3, 1E-2, 007, -0, 12345678901234567890123, -0xFFFFFFFFFFFFFFFF]",
        )?;
        assert_eq!(
            json,
            "[1.50,0.5,5.0,5.0e3,1E-2,7,-0,12345678901234567890123,-18446744073709551615]"
        );

        // Large unsigned and huge negative hex
        assert!(parse("18446744073709551615").is_ok());
        assert!(parse("-0xFFFFFFFFFFFFFFFF").is_ok());

        // Error paths
        for bad in [
            "/* unterminated",
            "{a: 1} trailing",
            "{1bad: 1}",
            "{a 1}",
            "{a: 1 b: 2}",
            "[1 2]",
            "'unterminated",
            "'raw\nnewline'",
            "'\\'",
            "'\\x1'",
            "'\\xZZ'",
            "'\\uD83D\\u0041'",
            "0x",
            "0xFFFFFFFFFFFFFFFFF",
            ".",
            "1e",
            "1e400",
            "+",
            "@",
        ] {
            assert!(parse(bad).is_err(), "expected error for {bad}");
        }
        // Exceed MAX_DEPTH
        let deep = format!("{}{}", "[".repeat(MAX_DEPTH + 2), "]".repeat(MAX_DEPTH + 2));
        assert!(parse(&deep).is_err());
        Ok(())
    }
}
