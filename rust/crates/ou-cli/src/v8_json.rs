//! The message Node's `JSON.parse` (V8's JSON parser) throws for text that is not JSON, which
//! `packages/CLI` prints as it is for a `--file` it cannot read: where V8 stops, and what it
//! says there, with positions in UTF-16 code units.

const NOT_WHITESPACE_AFTER: &str = "Unexpected non-whitespace character after JSON";
const NO_NUMBER_AFTER_MINUS: &str = "No number after minus sign in JSON";
const UNTERMINATED_FRACTION: &str = "Unterminated fractional number in JSON";
const EXPONENT_MISSING: &str = "Exponent part is missing a number in JSON";
const UNTERMINATED_STRING: &str = "Unterminated string in JSON";
const BAD_UNICODE_ESCAPE: &str = "Bad Unicode escape in JSON";
const BAD_ESCAPED_CHARACTER: &str = "Bad escaped character in JSON";
const BAD_CONTROL_CHARACTER: &str = "Bad control character in string literal in JSON";
const PROPERTY_NAME_OR_BRACE: &str = "Expected property name or '}' in JSON";
const DOUBLE_QUOTED_NAME: &str = "Expected double-quoted property name in JSON";
const COLON_AFTER_NAME: &str = "Expected ':' after property name in JSON";
const COMMA_OR_BRACE: &str = "Expected ',' or '}' after property value in JSON";
const COMMA_OR_BRACKET: &str = "Expected ',' or ']' after array element in JSON";

/// How many characters of the text V8 quotes on each side of an unexpected one, and the
/// length up to which it quotes the whole text.
const CONTEXT: usize = 10;
const WHOLE_TEXT_UP_TO: usize = CONTEXT * 2 + 1;

/// The message `JSON.parse(text)` throws, or `None` when V8 reads `text` as JSON.
pub fn json_parse_error(text: &str) -> Option<String> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut parser = Parser {
        units: &units,
        at: 0,
    };
    parser.document().err()
}

struct Parser<'a> {
    units: &'a [u16],
    at: usize,
}

type Parsed = Result<(), String>;

fn is_digit(unit: u16) -> bool {
    (u16::from(b'0')..=u16::from(b'9')).contains(&unit)
}

fn is_hex_digit(unit: u16) -> bool {
    char::from_u32(u32::from(unit)).is_some_and(|ch| ch.is_ascii_hexdigit())
}

impl Parser<'_> {
    fn peek(&self) -> Option<u16> {
        self.units.get(self.at).copied()
    }

    fn peek_is(&self, ascii: u8) -> bool {
        self.peek() == Some(u16::from(ascii))
    }

    fn skip_whitespace(&mut self) {
        while self
            .peek()
            .is_some_and(|unit| b" \t\n\r".map(u16::from).contains(&unit))
        {
            self.at += 1;
        }
    }

    /// A value, then nothing but white space.
    fn document(&mut self) -> Parsed {
        self.value()?;
        self.skip_whitespace();
        match self.peek() {
            Some(_) => Err(self.report(Some(NOT_WHITESPACE_AFTER))),
            None => Ok(()),
        }
    }

    fn value(&mut self) -> Parsed {
        self.skip_whitespace();
        match self.peek().and_then(|unit| u8::try_from(unit).ok()) {
            Some(b'"') => self.string(),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(b'{') => self.object(),
            Some(b'[') => self.array(),
            Some(b't') => self.literal("true"),
            Some(b'f') => self.literal("false"),
            Some(b'n') => self.literal("null"),
            _ => Err(self.report(None)),
        }
    }

    fn literal(&mut self, word: &str) -> Parsed {
        for expected in word.encode_utf16() {
            if self.peek() != Some(expected) {
                return Err(self.report(None));
            }
            self.at += 1;
        }
        Ok(())
    }

    fn digits(&mut self) {
        while self.peek().is_some_and(is_digit) {
            self.at += 1;
        }
    }

    fn number(&mut self) -> Parsed {
        if self.peek_is(b'-') {
            self.at += 1;
            if !self.peek().is_some_and(is_digit) {
                return Err(self.report(Some(NO_NUMBER_AFTER_MINUS)));
            }
        }
        if self.peek_is(b'0') {
            self.at += 1;
            // A leading zero stands alone: the digit after it is an unexpected number.
            if self.peek().is_some_and(is_digit) {
                return Err(self.report(None));
            }
        } else {
            self.digits();
        }
        if self.peek_is(b'.') {
            self.at += 1;
            if !self.peek().is_some_and(is_digit) {
                return Err(self.report(Some(UNTERMINATED_FRACTION)));
            }
            self.digits();
        }
        if self.peek_is(b'e') || self.peek_is(b'E') {
            self.at += 1;
            if self.peek_is(b'+') || self.peek_is(b'-') {
                self.at += 1;
            }
            if !self.peek().is_some_and(is_digit) {
                return Err(self.report(Some(EXPONENT_MISSING)));
            }
            self.digits();
        }
        Ok(())
    }

    fn string(&mut self) -> Parsed {
        self.at += 1;
        loop {
            let Some(unit) = self.peek() else {
                return Err(self.report(Some(UNTERMINATED_STRING)));
            };
            if unit == u16::from(b'"') {
                self.at += 1;
                return Ok(());
            }
            if unit < 0x20 {
                return Err(self.report(Some(BAD_CONTROL_CHARACTER)));
            }
            self.at += 1;
            if unit != u16::from(b'\\') {
                continue;
            }
            match self.peek().and_then(|unit| u8::try_from(unit).ok()) {
                Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => self.at += 1,
                Some(b'u') => {
                    self.at += 1;
                    for _ in 0..4 {
                        if !self.peek().is_some_and(is_hex_digit) {
                            return Err(self.report(Some(BAD_UNICODE_ESCAPE)));
                        }
                        self.at += 1;
                    }
                }
                // The text ends after the backslash: an unexpected end.
                _ if self.peek().is_none() => return Err(self.report(None)),
                _ => return Err(self.report(Some(BAD_ESCAPED_CHARACTER))),
            }
        }
    }

    fn object(&mut self) -> Parsed {
        self.at += 1;
        self.skip_whitespace();
        if self.peek_is(b'}') {
            self.at += 1;
            return Ok(());
        }
        let mut expected_name = PROPERTY_NAME_OR_BRACE;
        loop {
            if !self.peek_is(b'"') {
                return Err(self.report(Some(expected_name)));
            }
            self.string()?;
            self.skip_whitespace();
            if !self.peek_is(b':') {
                return Err(self.report(Some(COLON_AFTER_NAME)));
            }
            self.at += 1;
            self.value()?;
            self.skip_whitespace();
            if self.peek_is(b'}') {
                self.at += 1;
                return Ok(());
            }
            if !self.peek_is(b',') {
                return Err(self.report(Some(COMMA_OR_BRACE)));
            }
            self.at += 1;
            self.skip_whitespace();
            expected_name = DOUBLE_QUOTED_NAME;
        }
    }

    fn array(&mut self) -> Parsed {
        self.at += 1;
        self.skip_whitespace();
        if self.peek_is(b']') {
            self.at += 1;
            return Ok(());
        }
        loop {
            self.value()?;
            self.skip_whitespace();
            if self.peek_is(b']') {
                self.at += 1;
                return Ok(());
            }
            if !self.peek_is(b',') {
                return Err(self.report(Some(COMMA_OR_BRACKET)));
            }
            self.at += 1;
        }
    }

    /// V8's `ReportUnexpectedToken` where the parser stands: what it expected there, when it
    /// says; else the end of the text, a number, a string, or the character, quoted with the
    /// text around it.
    fn report(&self, expected: Option<&str>) -> String {
        let position = self.at;
        let located = |what: &str| {
            let (line, column) = self.line_and_column();
            format!("{what} at position {position} (line {line} column {column})")
        };
        if let Some(what) = expected {
            return located(what);
        }
        let Some(unit) = self.peek() else {
            return "Unexpected end of JSON input".to_string();
        };
        if unit == u16::from(b'"') {
            return located("Unexpected string in JSON");
        }
        if unit == u16::from(b'-') || is_digit(unit) {
            return located("Unexpected number in JSON");
        }
        let text = String::from_utf16_lossy(self.units);
        if ["NaN", "Infinity", "undefined", "[object Object]"].contains(&text.as_str()) {
            return format!("\"{text}\" is not valid JSON");
        }
        let token = String::from_utf16_lossy(&[unit]);
        let length = self.units.len();
        let part = |from: usize, to: usize| String::from_utf16_lossy(&self.units[from..to]);
        if length <= WHOLE_TEXT_UP_TO {
            format!("Unexpected token '{token}', \"{text}\" is not valid JSON")
        } else if position < CONTEXT {
            let start = part(0, position + CONTEXT);
            format!("Unexpected token '{token}', \"{start}\"... is not valid JSON")
        } else if position < length - CONTEXT {
            let around = part(position - CONTEXT, position + CONTEXT);
            format!("Unexpected token '{token}', ...\"{around}\"... is not valid JSON")
        } else {
            let end = part(position - CONTEXT, length);
            format!("Unexpected token '{token}', ...\"{end}\" is not valid JSON")
        }
    }

    /// The line and column of the position, from 1: `\r\n`, `\r` and `\n` each end a line.
    fn line_and_column(&self) -> (usize, usize) {
        let (mut line, mut line_start) = (1, 0);
        let mut index = 0;
        while index < self.at {
            let crlf = self.units.get(index..index + 2) == Some(&[13, 10][..]);
            if crlf && index + 1 < self.at {
                index += 1;
            }
            if self
                .units
                .get(index)
                .is_some_and(|unit| *unit == 13 || *unit == 10)
            {
                line += 1;
                line_start = index + 1;
            }
            index += 1;
        }
        (line, 1 + self.at - line_start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The messages Node 26's `JSON.parse` threw for each text.
    #[test]
    fn messages_are_the_ones_node_throws() {
        let long = "a".repeat(71);
        let cases: Vec<(&str, Option<&str>)> = vec![
            ("", Some("Unexpected end of JSON input")),
            (" ", Some("Unexpected end of JSON input")),
            ("{", Some("Expected property name or '}' in JSON at position 1 (line 1 column 2)")),
            ("}", Some("Unexpected token '}', \"}\" is not valid JSON")),
            ("[", Some("Unexpected end of JSON input")),
            ("]", Some("Unexpected token ']', \"]\" is not valid JSON")),
            ("{\"a\":1,}", Some("Expected double-quoted property name in JSON at position 7 (line 1 column 8)")),
            ("xyz", Some("Unexpected token 'x', \"xyz\" is not valid JSON")),
            ("[1,2", Some("Expected ',' or ']' after array element in JSON at position 4 (line 1 column 5)")),
            ("{\"a\" 1}", Some("Expected ':' after property name in JSON at position 5 (line 1 column 6)")),
            ("12 3", Some("Unexpected non-whitespace character after JSON at position 3 (line 1 column 4)")),
            ("{\"a\":\"b\n\"}", Some("Bad control character in string literal in JSON at position 7 (line 1 column 8)")),
            ("\"abc", Some("Unterminated string in JSON at position 4 (line 1 column 5)")),
            ("{a:1}", Some("Expected property name or '}' in JSON at position 1 (line 1 column 2)")),
            ("-", Some("No number after minus sign in JSON at position 1 (line 1 column 2)")),
            ("-x", Some("No number after minus sign in JSON at position 1 (line 1 column 2)")),
            ("1e", Some("Exponent part is missing a number in JSON at position 2 (line 1 column 3)")),
            ("1e+", Some("Exponent part is missing a number in JSON at position 3 (line 1 column 4)")),
            ("1.", Some("Unterminated fractional number in JSON at position 2 (line 1 column 3)")),
            ("1.x", Some("Unterminated fractional number in JSON at position 2 (line 1 column 3)")),
            ("01", Some("Unexpected number in JSON at position 1 (line 1 column 2)")),
            ("[1,]", Some("Unexpected token ']', \"[1,]\" is not valid JSON")),
            (long.as_str(), Some("Unexpected token 'a', \"aaaaaaaaaa\"... is not valid JSON")),
            ("{\"a\":1}x", Some("Unexpected non-whitespace character after JSON at position 7 (line 1 column 8)")),
            ("\"\\x\"", Some("Bad escaped character in JSON at position 2 (line 1 column 3)")),
            ("\"\\u12g4\"", Some("Bad Unicode escape in JSON at position 5 (line 1 column 6)")),
            ("\"\\", Some("Unexpected end of JSON input")),
            ("\"\\u12", Some("Bad Unicode escape in JSON at position 5 (line 1 column 6)")),
            ("tru", Some("Unexpected end of JSON input")),
            ("trux", Some("Unexpected token 'x', \"trux\" is not valid JSON")),
            ("nul", Some("Unexpected end of JSON input")),
            ("fals", Some("Unexpected end of JSON input")),
            ("undefined", Some("\"undefined\" is not valid JSON")),
            ("NaN", Some("\"NaN\" is not valid JSON")),
            ("Infinity", Some("\"Infinity\" is not valid JSON")),
            ("[object Object]", Some("\"[object Object]\" is not valid JSON")),
            ("\u{feff}{}", Some("Unexpected token '\u{feff}', \"\u{feff}{}\" is not valid JSON")),
            ("{\"a\":1", Some("Expected ',' or '}' after property value in JSON at position 6 (line 1 column 7)")),
            ("{\"a\":", Some("Unexpected end of JSON input")),
            ("{\"a\"", Some("Expected ':' after property name in JSON at position 4 (line 1 column 5)")),
            ("[1 2]", Some("Expected ',' or ']' after array element in JSON at position 3 (line 1 column 4)")),
            ("{\"a\":1 \"b\":2}", Some("Expected ',' or '}' after property value in JSON at position 7 (line 1 column 8)")),
            ("\r\n\r\n x", Some("Unexpected token 'x', \"\r\n\r\n x\" is not valid JSON")),
            ("\n\n  {\"a\":\n tru }", Some("Unexpected token ' ', \"\n\n  {\"a\":\n tru }\" is not valid JSON")),
            ("[\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\", x]", Some("Unexpected token 'x', ...\"aaaaaaa\", x]\" is not valid JSON")),
            ("[1, 2, 3, 4, 5, 6, 7, 8, 9, x]", Some("Unexpected token 'x', ...\" 7, 8, 9, x]\" is not valid JSON")),
            ("{\"a\":1}\n\n}", Some("Unexpected non-whitespace character after JSON at position 9 (line 3 column 1)")),
            ("[-]", Some("No number after minus sign in JSON at position 2 (line 1 column 3)")),
            ("{\"\\u00e9\":1,,}", Some("Expected double-quoted property name in JSON at position 12 (line 1 column 13)")),
            ("[1,\n,2]", Some("Unexpected token ',', \"[1,\n,2]\" is not valid JSON")),
            ("\"a\tb\"", Some("Bad control character in string literal in JSON at position 2 (line 1 column 3)")),
            ("1.5e3x", Some("Unexpected non-whitespace character after JSON at position 5 (line 1 column 6)")),
            ("-01", Some("Unexpected number in JSON at position 2 (line 1 column 3)")),
            ("-0.e1", Some("Unterminated fractional number in JSON at position 3 (line 1 column 4)")),
            ("[01]", Some("Unexpected number in JSON at position 2 (line 1 column 3)")),
            ("{\"a\":01}", Some("Unexpected number in JSON at position 6 (line 1 column 7)")),
            ("\"\\uD83D\"", None),
            ("1E5", None),
            ("[] ]", Some("Unexpected non-whitespace character after JSON at position 3 (line 1 column 4)")),
            ("\r\r\nx", Some("Unexpected token 'x', \"\r\r\nx\" is not valid JSON")),
            ("{\"é😀\":tru}", Some("Unexpected token '}', \"{\"é😀\":tru}\" is not valid JSON")),
            ("{\"a\":1,\"b\"}", Some("Expected ':' after property name in JSON at position 10 (line 1 column 11)")),
            ("{,}", Some("Expected property name or '}' in JSON at position 1 (line 1 column 2)")),
            ("[,]", Some("Unexpected token ',', \"[,]\" is not valid JSON")),
            ("{\"a\"::1}", Some("Unexpected token ':', \"{\"a\"::1}\" is not valid JSON")),
            ("\"\u{0}\"", Some("Bad control character in string literal in JSON at position 1 (line 1 column 2)")),
            ("[\"\\", Some("Unexpected end of JSON input")),
            ("-1.5E-3", None),
            ("{\"x\":[1,{\"y\":nul}]}", Some("Unexpected token '}', \"{\"x\":[1,{\"y\":nul}]}\" is not valid JSON")),
            ("\"€€€€€€€€€€€€€€€€€€€€€€€€\" x", Some("Unexpected non-whitespace character after JSON at position 27 (line 1 column 28)")),
            ("tr\"", Some("Unexpected string in JSON at position 2 (line 1 column 3)")),
            ("{\"aaaaaaaaaaaaaaaaaaaa\": x, \"bbbbbbbbbbbbbbbbbbbb\": 1}", Some("Unexpected token 'x', ...\"aaaaaaa\": x, \"bbbbbb\"... is not valid JSON")),
            ("{\r\n\"a\": 1,\r\n\"b\" 2}", Some("Expected ':' after property name in JSON at position 16 (line 3 column 5)")),
            ("[1,\r\n2,\r\n\r\nx]", Some("Unexpected token 'x', \"[1,\r\n2,\r\n\r\nx]\" is not valid JSON")),
        ];
        for (text, message) in cases {
            assert_eq!(json_parse_error(text).as_deref(), message, "{text:?}");
        }
    }

    #[test]
    fn valid_json_of_every_kind_parses() {
        for text in [
            "{\"a\":[true,false,null,\"\\\"\\\\\\/\\b\\f\\n\\r\\t\\u00E9\",-0,0.5e-2,12]}",
            "[ ]",
            "{ }",
            " \t\r\n\"x\"",
        ] {
            assert_eq!(json_parse_error(text), None, "{text}");
        }
    }
}
