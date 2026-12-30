//! A list under a credential's name: each of its items is a credential, as the one value of that
//! name would be. An object in such a list stays readable and is judged by its own names.
//!
//! JSON lists are read here, and the lists and single values behind a name as Python, PHP and
//! Ruby print it (`'name': `, `'name' => `, `:name=>`). [`crate::inline_pairs`] masks a list
//! behind a bare name as one value, and [`crate::generic`] one that is written over several
//! lines.

use crate::generic::{
    char_at, is_blank, is_credential_key, is_exempt_value, run_end, REDACTED_MARKER,
    REDACTED_PREFIX,
};
use crate::inline_pairs::{is_name_char, MAX_QUOTE_ESCAPES};
use crate::js;

/// Words in a list that say nothing.
const NO_VALUES: [&str; 6] = ["null", "none", "nil", "undefined", "true", "false"];

/// Whether the items of a list under `name` are credentials. A single `Tokens:` names an object
/// of Kubernetes, and a list of tokens holds them.
pub(crate) fn is_credential_list_name(name: &str) -> bool {
    is_credential_key(name) || js::trim(name).eq_ignore_ascii_case("tokens")
}

/// Where the marker ends that stands at byte `start`: what an earlier rule has masked.
fn marker_end(text: &str, start: usize) -> Option<usize> {
    if !text.get(start..)?.starts_with(REDACTED_PREFIX) {
        return None;
    }
    let end = run_end(text, start + REDACTED_PREFIX.len(), |c| {
        c.is_ascii_alphanumeric() || c == '-'
    });
    (char_at(text, end) == Some(']')).then_some(end + 1)
}

/// A string in quotes: where what it says begins and ends, and where the string itself ends.
struct Quoted {
    from: usize,
    to: usize,
    end: usize,
}

/// The string in quotes that begins at byte `start`, with the backslashes in front of its quote
/// when it stands inside another string (`\"a\"`). It ends at the next quote behind as many of
/// them. One that is cut off ends where the string around it does, or with the text.
fn quoted_at(text: &str, start: usize) -> Option<Quoted> {
    let opening = run_end(text, start, |c| c == '\\');
    let quote = char_at(text, opening).filter(|c| matches!(c, '"' | '\''))?;
    let escapes = opening - start;
    if escapes > MAX_QUOTE_ESCAPES {
        return None;
    }
    let from = opening + 1;
    for (at, _) in text.get(from..)?.match_indices(quote) {
        let at = from + at;
        let before = text.get(from..at)?;
        let backslashes = before.len() - before.trim_end_matches('\\').len();
        // An escaped backslash is `2 * (escapes + 1)` of them, and says nothing of the quote.
        if backslashes % (2 * (escapes + 1)) == escapes {
            return Some(Quoted {
                from,
                to: at - escapes,
                end: at + 1,
            });
        }
        if backslashes < escapes {
            let end = at - backslashes;
            return Some(Quoted { from, to: end, end });
        }
    }
    let end = text.len();
    Some(Quoted { from, to: end, end })
}

/// The name in quotes that `text` ends with, and the quote behind it with its backslashes.
fn quoted_name_at_end(text: &str) -> Option<(&str, &str)> {
    let quote = text
        .chars()
        .next_back()
        .filter(|c| matches!(c, '"' | '\''))?;
    let head = text.get(..text.len() - 1)?.trim_end_matches('\\');
    let start = head.rfind(quote)? + 1;
    Some((head.get(start..)?, text.get(head.len()..)?))
}

/// The bare name that `text` ends with.
fn bare_name_at_end(text: &str) -> &str {
    let start = text.trim_end_matches(is_name_char).len();
    text.get(start..).unwrap_or_default()
}

/// The name of a list that is opened at the end of a line: `"name": [`, `name = [`.
pub(crate) fn name_of_opened_list(line: &str) -> Option<&str> {
    let before = js::trim_end(line)
        .strip_suffix('[')?
        .trim_end_matches(is_blank);
    let before = before
        .strip_suffix("=>")
        .or_else(|| before.strip_suffix(':'))
        .or_else(|| before.strip_suffix('='))?
        .trim_end_matches(is_blank);
    let name = match quoted_name_at_end(before) {
        Some((name, _)) => name,
        None => bare_name_at_end(before),
    };
    (!name.is_empty()).then_some(name)
}

/// Whether the list that a line's value opens (`[a,`) goes on in the lines below it. A list of
/// objects is judged there by their own names.
pub(crate) fn goes_on_below(value: &str) -> bool {
    value.strip_prefix('[').is_some_and(|list| {
        let ended = js::trim_end(list).trim_end_matches([',', ' ', '\t']);
        !js::trim_start(list).starts_with('{') && !ended.ends_with(']')
    })
}

/// Where the list `[a, b]`, `{a,b}` or `(a b)` ends that begins at byte `start`: with the text
/// when it is cut off. `None` for an empty one, and for a marker.
pub(crate) fn enclosed_end(text: &str, start: usize) -> Option<usize> {
    let opening = char_at(text, start)?;
    let closing = match opening {
        '[' => ']',
        '{' => '}',
        '(' => ')',
        _ => return None,
    };
    let is_empty = char_at(text, run_end(text, start + 1, is_blank))? == closing;
    if is_empty || text.get(start..)?.starts_with(REDACTED_PREFIX) {
        return None;
    }
    let mut depth = 0_usize;
    let mut begins_item = false;
    let mut position = start;
    while let Some(c) = char_at(text, position) {
        if c == opening {
            depth += 1;
        } else if c == closing {
            depth -= 1;
            if depth == 0 {
                return Some(position + 1);
            }
        }
        if begins_item && matches!(c, '"' | '\'' | '\\') {
            // A bracket inside an item ends no list. A quote that is never closed is a character.
            if let Some(item) = quoted_at(text, position).filter(|item| item.end > item.to) {
                position = item.end;
                begins_item = false;
                continue;
            }
        }
        begins_item = matches!(c, '[' | '{' | '(' | ',' | ':' | '=') || js::is_space(c);
        position += c.len_utf8();
    }
    Some(text.len())
}

/// A name in quotes, or a symbol of Ruby's.
struct Name<'t> {
    text: &'t str,
    /// The quote behind it, with the backslashes in front of that.
    quote: &'t str,
    value_start: usize,
}

/// The name whose `:` or `=>` stands at byte `at`.
fn name_before(text: &str, at: usize) -> Option<Name<'_>> {
    let rest = text.get(at..)?;
    let is_arrow = rest.starts_with("=>");
    if !is_arrow && !rest.starts_with(':') {
        return None;
    }
    let before = text.get(..at)?.trim_end_matches(is_blank);
    let (name, quote) = match quoted_name_at_end(before) {
        Some(quoted) => quoted,
        None if is_arrow => {
            let symbol = bare_name_at_end(before);
            before.strip_suffix(symbol)?.strip_suffix(':')?;
            (symbol, "\"")
        }
        None => return None,
    };
    Some(Name {
        text: name,
        quote,
        value_start: run_end(text, at + if is_arrow { 2 } else { 1 }, is_blank),
    })
}

/// A text that is read once from its start, and what was masked in it so far.
struct Reader<'t> {
    text: &'t str,
    position: usize,
    /// The lists and objects around `position`, from a credential's list on, the innermost
    /// last: whether what stands in each is a credential.
    around: Vec<bool>,
    /// The quote of the credential's name read last.
    quote: &'t str,
    out: String,
    /// Up to where `text` is in `out`.
    copied: usize,
    count: usize,
}

impl<'t> Reader<'t> {
    fn read(mut self) -> (String, usize) {
        while let Some(c) = char_at(self.text, self.position) {
            let next = self.position + c.len_utf8();
            let end = if matches!(c, ':' | '=') {
                name_before(self.text, self.position).map(|name| self.read_value_of(&name))
            } else {
                let innermost = self.around.last().copied();
                innermost.map(|is_credential| self.read_in_list(c, is_credential))
            };
            self.position = end.unwrap_or(next).max(next);
        }
        self.out
            .push_str(self.text.get(self.copied..).unwrap_or_default());
        (self.out, self.count)
    }

    /// Reads the value of `name`, or the bracket that opens its list, and says where that ends.
    fn read_value_of(&mut self, name: &Name<'t>) -> usize {
        let start = name.value_start;
        let value = self.text.get(start..).unwrap_or_default();
        if value.starts_with(['[', '(']) && !value.starts_with(REDACTED_PREFIX) {
            if !is_credential_list_name(name.text) {
                return start;
            }
            self.quote = name.quote;
            self.around.push(true);
            return start + 1;
        }
        // Any other word behind a name in quotes may be a sentence's: `volume "certs" : secret x`.
        let is_number = value
            .strip_prefix('-')
            .unwrap_or(value)
            .starts_with(|c: char| c.is_ascii_digit());
        let is_string = value
            .get(string_prefix_length(value)..)
            .is_some_and(|value| value.trim_start_matches('\\').starts_with(['"', '\'']));
        if (is_number || is_string) && is_credential_key(name.text) {
            self.quote = name.quote;
            return self.mask_value(start);
        }
        start
    }

    /// Reads what begins with `c` in a list or an object, and says where it ends.
    fn read_in_list(&mut self, c: char, is_credential: bool) -> usize {
        let start = self.position;
        let next = start + c.len_utf8();
        match c {
            '[' | '(' => {
                let marker = marker_end(self.text, start);
                if marker.is_none() {
                    self.around.push(is_credential);
                }
                return marker.unwrap_or(next);
            }
            '{' => {
                self.around.push(false);
                return next;
            }
            ']' | ')' | '}' => {
                self.around.pop();
                return next;
            }
            ',' => return next,
            _ if js::is_space(c) => return next,
            _ => {}
        }
        let after_escapes = run_end(self.text, start, |c| c == '\\');
        let escapes = after_escapes - start;
        match char_at(self.text, after_escapes) {
            // A line break between the items of a list that stands inside a string.
            Some('n' | 'r' | 't') if escapes > 0 => return after_escapes + 1,
            // That string ends, and what is left of the list with it.
            Some('"') if escapes + 1 < self.quote.len() => {
                self.around.clear();
                return after_escapes + 1;
            }
            _ => {}
        }
        if is_credential {
            return self.mask_value(start);
        }
        // A string of an object: no bracket in it counts, and it may hold JSON of its own.
        let Some(string) = quoted_at(self.text, start) else {
            return after_escapes;
        };
        let body = self.text.get(string.from..string.to).unwrap_or_default();
        let (masked, count) = mask_quoted_names(body);
        if count > 0 {
            self.replace(string.from, string.to, &masked);
            self.count += count;
        }
        string.end
    }

    /// Masks the string, the number or the word from byte `start` and says where it ends. What
    /// has no quotes gets those of its name.
    fn mask_value(&mut self, start: usize) -> usize {
        if let Some(end) = marker_end(self.text, start) {
            return end;
        }
        let value = self.text.get(start..).unwrap_or_default();
        if let Some(string) = quoted_at(self.text, start + string_prefix_length(value)) {
            let body = self.text.get(string.from..string.to).unwrap_or_default();
            if !is_exempt_value(body) {
                self.replace(string.from, string.to, REDACTED_MARKER);
                self.count += 1;
            }
            return string.end;
        }
        let after_escapes = run_end(self.text, start, |c| c == '\\');
        let end = run_end(self.text, after_escapes, |c| {
            !js::is_space(c) && !matches!(c, ',' | ']' | '}' | ')' | '\\' | '"' | '\'')
        });
        let word = self.text.get(start..end).unwrap_or_default();
        let says_nothing = word.is_empty()
            || NO_VALUES
                .iter()
                .any(|no_value| word.eq_ignore_ascii_case(no_value));
        if !says_nothing {
            let masked = format!("{quote}{REDACTED_MARKER}{quote}", quote = self.quote);
            self.replace(start, end, &masked);
            self.count += 1;
        }
        end
    }

    fn replace(&mut self, from: usize, to: usize, by: &str) {
        self.out
            .push_str(self.text.get(self.copied..from).unwrap_or_default());
        self.out.push_str(by);
        self.copied = to;
    }
}

/// How long the letter is that Python writes in front of a string: `u'a'`, `b'a'`.
fn string_prefix_length(value: &str) -> usize {
    let is_prefixed = value
        .strip_prefix(['u', 'b'])
        .is_some_and(|string| string.starts_with(['"', '\'']));
    usize::from(is_prefixed)
}

/// Every credential of `text` masked whose name stands in quotes, or is a symbol of Ruby's: its
/// single value, and each item of its list.
pub(crate) fn mask_quoted_names(text: &str) -> (String, usize) {
    Reader {
        text,
        position: 0,
        around: Vec::new(),
        quote: "\"",
        out: String::with_capacity(text.len()),
        copied: 0,
        count: 0,
    }
    .read()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[track_caller]
    fn assert_masked(text: &str, masked: &str, count: usize) {
        assert_eq!(
            mask_quoted_names(text),
            (masked.to_string(), count),
            "{text}"
        );
        // What a machine masked is masked again by the server, and stays as it is.
        assert_eq!(
            mask_quoted_names(masked),
            (masked.to_string(), 0),
            "{masked}"
        );
    }

    #[test]
    fn every_item_of_a_json_list_is_masked() {
        for (text, masked, count) in [
            (
                r#"{"headers":{"x-api-key":["a1","b2"],"accept":["*/*"]}}"#,
                r#"{"headers":{"x-api-key":["[redacted]","[redacted]"],"accept":["*/*"]}}"#,
                2,
            ),
            (
                r#"{"tokens":["a1",12345,null,""],"page":1}"#,
                r#"{"tokens":["[redacted]","[redacted]",null,""],"page":1}"#,
                2,
            ),
            (
                r#"{"cookies":[["sid","a1"]],"user":"bob"}"#,
                r#"{"cookies":[["[redacted]","[redacted]"]],"user":"bob"}"#,
                2,
            ),
            (
                r#"{"passwords":["a]1","b\"2"],"user":"bob"}"#,
                r#"{"passwords":["[redacted]","[redacted]"],"user":"bob"}"#,
                2,
            ),
            (
                r#"msg="{\"tokens\":[\"a1\",12345],\"user\":\"bob\"}""#,
                r#"msg="{\"tokens\":[\"[redacted]\",\"[redacted]\"],\"user\":\"bob\"}""#,
                2,
            ),
            (
                r#"msg="{\n  \"tokens\": [\n    \"a1\",\n    12345\n  ],\n  \"user\": \"bob\"\n}""#,
                r#"msg="{\n  \"tokens\": [\n    \"[redacted]\",\n    \"[redacted]\"\n  ],\n  \"user\": \"bob\"\n}""#,
                2,
            ),
        ] {
            assert_masked(text, masked, count);
        }
    }

    #[test]
    fn a_list_that_is_cut_off_is_masked_to_its_end() {
        for (text, masked, count) in [
            (
                r#"{"passwords":["a1","b2"#,
                r#"{"passwords":["[redacted]","[redacted]"#,
                2,
            ),
            (
                r#"{"body":"{\"tokens\":[\"a1","status":500,"user":"bob"}"#,
                r#"{"body":"{\"tokens\":[\"[redacted]","status":500,"user":"bob"}"#,
                1,
            ),
            (
                r#"{"body":"{\"tokens\":[\"a1\"","status":500,"user":"bob"}"#,
                r#"{"body":"{\"tokens\":[\"[redacted]\"","status":500,"user":"bob"}"#,
                1,
            ),
        ] {
            assert_masked(text, masked, count);
        }
    }

    #[test]
    fn a_name_is_read_as_python_php_and_ruby_print_it() {
        for (text, masked, count) in [
            (
                "x {'x-api-key': ['a1', 'b2'], 'user': 'bob'}",
                "x {'x-api-key': ['[redacted]', '[redacted]'], 'user': 'bob'}",
                2,
            ),
            (
                "x {'password': 'a1', 'pin_token': 1234, 'user': 'bob'}",
                "x {'password': '[redacted]', 'pin_token': '[redacted]', 'user': 'bob'}",
                2,
            ),
            (
                "x {u'passwords': (u'a1', b'b2'), u'user': u'bob'}",
                "x {u'passwords': (u'[redacted]', b'[redacted]'), u'user': u'bob'}",
                2,
            ),
            (
                "'passwords' => ['a1', 'b2'], 'user' => 'bob',",
                "'passwords' => ['[redacted]', '[redacted]'], 'user' => 'bob',",
                2,
            ),
            (
                r#"Parameters: {:password=>"a1", "token" => "b2", :user=>"bob"}"#,
                r#"Parameters: {:password=>"[redacted]", "token" => "[redacted]", :user=>"bob"}"#,
                2,
            ),
        ] {
            assert_masked(text, masked, count);
        }
    }

    #[test]
    fn an_object_in_a_list_is_judged_by_its_own_names() {
        let list = r#"{"credentials":[{"name":"db","scopes":["read"]}],"page":1}"#;
        assert_masked(list, list, 0);
        assert_masked(
            "x {'secrets': [{'name': 'db', 'cfg': \"{'password': 'a1'}]\"}, 'b2'], 'user': 'bob'}",
            "x {'secrets': [{'name': 'db', 'cfg': \"{'password': '[redacted]'}]\"}, '[redacted]'], 'user': 'bob'}",
            2,
        );
    }

    #[test]
    fn what_names_no_credential_stays_as_it_is() {
        for text in [
            "",
            r#"{"resources":["secrets","pods"],"verbs":["get"]}"#,
            r#"{"passwords":[],"tokens":512,"token":null}"#,
            r#"volume "db-creds" : secret "db-creds" not found"#,
            r#"{"oauthScopes":["https://www.googleapis.com/auth/logging.write"]}"#,
            "a: b => c = [d] 'e': \"",
        ] {
            assert_masked(text, text, 0);
        }
    }

    #[test]
    fn a_list_behind_a_bare_name_ends_at_its_own_bracket() {
        for (list, end) in [
            ("[a b] c", 5),
            ("{a,b},c", 5),
            ("(a (b) c) d", 9),
            ("[[a] [b]] c", 9),
            ("['a]', \"b]\"] c", 12),
            (r#"[\"a]\"] c"#, 8),
            ("[it's a] b", 8),
            ("[a, b", 5),
        ] {
            assert_eq!(enclosed_end(list, 0), Some(end), "{list}");
        }
        for none in ["", "a", "[", "[]", "{ }", "[redacted]", "[redacted-jwt] a"] {
            assert_eq!(enclosed_end(none, 0), None, "{none}");
        }
    }

    #[test]
    fn a_list_that_a_line_opens_is_read_with_its_name() {
        for (line, name) in [
            ("  \"x-api-key\": [", Some("x-api-key")),
            (r#"msg="{\"tokens\": ["#, Some("tokens")),
            ("'passwords' => [ ", Some("passwords")),
            ("  + passwords = [", Some("passwords")),
            ("api_keys=[", Some("api_keys")),
            ("passwords: [a,", None),
            (" = [", None),
            ("[", None),
        ] {
            assert_eq!(name_of_opened_list(line), name, "{line}");
        }
        for (value, goes_on) in [
            ("[a,", true),
            ("[a, b],", false),
            ("[{name: a,", false),
            ("a", false),
        ] {
            assert_eq!(goes_on_below(value), goes_on, "{value}");
        }
    }
}
