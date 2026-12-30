//! `name=value` and `name: value` pairs anywhere in a line, each judged by its own name: in
//! plain text, in the query of an address, in a connection string, and inside the value of
//! another pair, which is looked into where that pair's own name is harmless. What stands
//! around a masked value stays readable.
//!
//! In plain text a pair is read as Node read one (`INLINE_PAIR_REGEX`): behind white space, a
//! bracket, a comma, a quote or an escaped line break. A list is one value there (`[a, b]`,
//! `{a,b}`, `a,b`), and `name[0]` is one of its items.

use crate::generic::{
    char_at, char_before, is_blank, is_credential_key, is_exempt_value, run_end, REDACTED_MARKER,
    REDACTED_PREFIX,
};
use crate::js;
use crate::lists::{enclosed_end, is_credential_list_name};
use fancy_regex::Regex;
use std::sync::LazyLock;

/// `&` and `=` as the JSON writers that escape for HTML write them (Go's, Gson's).
const ESCAPED_AMPERSAND: &str = r"\u0026";
const ESCAPED_EQUALS: &str = r"\u003d";

/// Behind how many backslashes a quote still opens a value: a string three strings deep.
pub(crate) const MAX_QUOTE_ESCAPES: usize = 7;

/// A signature is a credential in an address and in a connection string: who has the address
/// may do what it was signed for.
static SIGNATURE_NAME: LazyLock<Option<Regex>> =
    LazyLock::new(|| js::regex(r"(?:^|[-_.])sig(?:nature)?$", "i"));

/// What stands in front of a pair, which says how the pair is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// Nothing, white space, a bracket, a comma, a quote or a line break.
    Text,
    /// The start of another pair's value, behind a space: a `:` separates only with a space
    /// after it (`image: auth:1.2` is an image and its tag).
    SpacedValue,
    /// The start of another pair's value, or a `=`: `name=value` only.
    Value,
    /// `?`, `&` or `#`: `name=value`, up to the next `&`.
    Address,
    /// `;`: `name=value`, up to the next `;`.
    ConnectionString,
}

impl Place {
    fn is_list(self) -> bool {
        matches!(self, Place::Address | Place::ConnectionString)
    }

    fn allows_blanks(self) -> bool {
        matches!(
            self,
            Place::Text | Place::SpacedValue | Place::ConnectionString
        )
    }
}

fn starts_with_escape(text: &str, escape: &str) -> bool {
    text.get(..escape.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(escape))
}

/// `\n`, `\r` or `\t`: a line break or a tab inside a JSON string.
fn starts_with_escaped_break(text: &str) -> bool {
    [r"\n", r"\r", r"\t"]
        .iter()
        .any(|escape| text.starts_with(escape))
}

/// What a pair may stand behind at byte `at`, and how long it is.
fn place_at(text: &str, at: usize) -> Option<(Place, usize)> {
    let rest = text.get(at..)?;
    let c = rest.chars().next()?;
    match c {
        '[' | ',' | '{' | '(' | '"' | '\'' => Some((Place::Text, 1)),
        '=' => Some((Place::Value, 1)),
        '&' if rest.starts_with("&amp;") => Some((Place::Address, "&amp;".len())),
        '?' | '&' | '#' => Some((Place::Address, 1)),
        ';' => Some((
            Place::ConnectionString,
            run_end(text, at + 1, is_blank) - at,
        )),
        '\\' if starts_with_escaped_break(rest) => Some((Place::Text, 2)),
        '\\' if starts_with_escape(rest, ESCAPED_AMPERSAND) => {
            Some((Place::Address, ESCAPED_AMPERSAND.len()))
        }
        '\\' if starts_with_escape(rest, ESCAPED_EQUALS) => {
            Some((Place::Value, ESCAPED_EQUALS.len()))
        }
        _ if js::is_space(c) => Some((Place::Text, c.len_utf8())),
        _ => None,
    }
}

pub(crate) fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '-')
}

/// A name in an address may name a field of a field (`user[password]`), escaped too.
fn is_address_name_char(c: char) -> bool {
    is_name_char(c) || matches!(c, '[' | ']' | '%' | '$')
}

/// How long the `=` at byte `at` is.
fn equals_length(text: &str, at: usize) -> Option<usize> {
    let rest = text.get(at..)?;
    if rest.starts_with('=') {
        return Some(1);
    }
    starts_with_escape(rest, ESCAPED_EQUALS).then_some(ESCAPED_EQUALS.len())
}

/// Where the bare value from byte `start` ends in plain text: at white space, a quote, `,`,
/// `;`, `&` or a closing bracket. A backslash is part of it unless it starts a line break or an
/// escaped `&`.
fn bare_value_end(text: &str, start: usize) -> usize {
    let mut index = start;
    while let Some(c) = char_at(text, index) {
        let ends = match c {
            ',' | ';' | '&' | ']' | '}' | ')' | '"' | '\'' => true,
            '\\' => {
                let rest = text.get(index..).unwrap_or_default();
                starts_with_escaped_break(rest) || starts_with_escape(rest, ESCAPED_AMPERSAND)
            }
            _ => js::is_space(c),
        };
        if ends {
            break;
        }
        index += c.len_utf8();
    }
    index
}

/// Where the bare value from byte `start` ends in an address or a connection string: at white
/// space, a quote or an escaped line break, and at what begins the next pair. Any other
/// character may be part of a password there.
fn listed_value_end(text: &str, start: usize, place: Place) -> usize {
    let mut index = start;
    while let Some(c) = char_at(text, index) {
        let ends = match (place, c) {
            (_, '"' | '\'') | (Place::Address, '&') | (Place::ConnectionString, ';') => true,
            // An address inside a connection string: `...;name=value` goes on behind it.
            (Place::Address, ';') => {
                let name_end = run_end(text, index + 1, is_name_char);
                equals_length(text, name_end).is_some()
            }
            _ => js::is_space(c),
        };
        if ends {
            break;
        }
        if c != '\\' {
            index += c.len_utf8();
            continue;
        }
        let after = run_end(text, index, |c| c == '\\');
        let last_escape = text.get(after - 1..).unwrap_or_default();
        let ends = matches!(
            char_at(text, after),
            None | Some('"' | '\'' | 'n' | 'r' | 't')
        ) || (place == Place::Address
            && starts_with_escape(last_escape, ESCAPED_AMPERSAND));
        if ends {
            break;
        }
        index = after;
    }
    index
}

/// The bare values read last, one for each way a value ends. Whatever begins inside one ends
/// where it ends, so a text is read once, however many pairs stand in each other.
#[derive(Default)]
struct KnownValues {
    text: Option<(usize, usize)>,
    address: Option<(usize, usize)>,
    connection_string: Option<(usize, usize)>,
}

impl KnownValues {
    fn end(&mut self, text: &str, start: usize, place: Place) -> usize {
        let known = match place {
            Place::Address => &mut self.address,
            Place::ConnectionString => &mut self.connection_string,
            Place::Text | Place::SpacedValue | Place::Value => &mut self.text,
        };
        if let Some((from, end)) = *known {
            if (from..=end).contains(&start) {
                return end;
            }
        }
        let end = if place.is_list() {
            listed_value_end(text, start, place)
        } else {
            bare_value_end(text, start)
        };
        *known = Some((start, end));
        end
    }
}

fn double_quoted_end(text: &str, start: usize) -> Option<usize> {
    let mut index = start + 1;
    loop {
        let c = char_at(text, index)?;
        match c {
            '"' => return Some(index + 1),
            '\\' => {
                let next = char_at(text, index + 1)?;
                if js::is_line_terminator(next) {
                    return None;
                }
                index += 1 + next.len_utf8();
            }
            _ => index += c.len_utf8(),
        }
    }
}

/// `{...}`, as a connection string writes a value that holds a `;`.
fn braced_end(text: &str, start: usize) -> Option<usize> {
    let body = start + 1;
    let close = body + text.get(body..)?.find(['}', '{', '"', '\''])?;
    (char_at(text, close) == Some('}')).then_some(close + 1)
}

/// `\"...\"`, as a quoted value is written inside a JSON string: up to the next quote behind as
/// many backslashes, or up to the end of the string it stands in. One cut off ends as a bare
/// value does.
fn escaped_quoted_end(
    text: &str,
    start: usize,
    place: Place,
    known: &mut KnownValues,
) -> Option<usize> {
    let quote = run_end(text, start, |c| c == '\\');
    let escapes = quote - start;
    if escapes > MAX_QUOTE_ESCAPES || char_at(text, quote) != Some('"') {
        return None;
    }
    let body = quote + 1;
    for (at, _) in text.get(body..)?.match_indices('"') {
        let before = text.get(body..body + at).unwrap_or_default();
        let closing_escapes = before.len() - before.trim_end_matches('\\').len();
        if closing_escapes == escapes {
            return Some(body + at + 1);
        }
        if closing_escapes < escapes {
            return Some(body + at - closing_escapes);
        }
    }
    Some(known.end(text, body, place))
}

/// Where the value from byte `start` ends, and whether it is written between quotes or braces.
fn value_end(
    text: &str,
    start: usize,
    place: Place,
    known: &mut KnownValues,
) -> Option<(usize, bool)> {
    let enclosed = match char_at(text, start)? {
        '"' => return Some((double_quoted_end(text, start)?, true)),
        '\'' => {
            let close = text.get(start + 1..)?.find('\'')?;
            return Some((start + 1 + close + 1, true));
        }
        '{' if place == Place::ConnectionString => braced_end(text, start),
        '\\' => escaped_quoted_end(text, start, place, known),
        _ => None,
    };
    if let Some(end) = enclosed {
        return Some((end, true));
    }
    let end = known.end(text, start, place);
    (end > start).then_some((end, false))
}

/// Where the place of an item ends that follows a name ending at byte `name_end`: `name[0]`.
fn index_end(text: &str, name_end: usize) -> usize {
    if char_at(text, name_end) != Some('[') {
        return name_end;
    }
    let end = run_end(text, name_end + 1, |c| c.is_ascii_digit());
    if char_at(text, end) == Some(']') {
        end + 1
    } else {
        name_end
    }
}

/// An image and its tag: `registry.example.com/auth:1.2.3`.
fn is_image(name: &str, separator: &str) -> bool {
    name.contains('/') && separator == ":"
}

struct Pair<'t> {
    name: &'t str,
    separator: &'t str,
    value: &'t str,
    value_start: usize,
    value_end: usize,
    /// Whether the value is written between quotes or brackets.
    is_enclosed: bool,
    /// Whether it is the list of a credential's name.
    is_list: bool,
}

/// The pair whose name begins at byte `start`; `is_inside` another pair's value.
fn pair_at<'t>(
    text: &'t str,
    start: usize,
    place: Place,
    is_inside: bool,
    known: &mut KnownValues,
) -> Option<Pair<'t>> {
    let name_end = if place == Place::Address {
        run_end(text, start, is_address_name_char)
    } else {
        run_end(text, start, is_name_char)
    };
    if name_end == start {
        return None;
    }
    let after_blanks = |at: usize| {
        if place.allows_blanks() {
            run_end(text, at, is_blank)
        } else {
            at
        }
    };
    let separator = after_blanks(index_end(text, name_end));
    let next = char_at(text, separator + 1);
    let is_colon = char_at(text, separator) == Some(':')
        && match place {
            // `module::function` is a path.
            Place::Text => !(is_inside && next == Some(':')),
            Place::SpacedValue => next.is_some_and(is_blank),
            Place::Value | Place::Address | Place::ConnectionString => false,
        };
    let length = if is_colon {
        1
    } else {
        equals_length(text, separator)?
    };
    // `==` compares. (Node read its second `=` as a value, and plain text is read as Node did.)
    let compares = !is_colon && char_at(text, separator + length) == Some('=');
    if compares && (is_inside || place != Place::Text) {
        return None;
    }
    let value_start = after_blanks(separator + length);
    let name = text.get(start..name_end)?;
    let separator = text.get(name_end..value_start)?;
    let may_be_list = !place.is_list()
        && matches!(char_at(text, value_start), Some('[' | '{' | '('))
        && !is_image(name, separator)
        && is_credential_list_name(name);
    let list_end = if may_be_list {
        enclosed_end(text, value_start)
    } else {
        None
    };
    let (value_end, is_enclosed) = match list_end {
        Some(end) => (known.end(text, end, Place::Text), true),
        None => value_end(text, value_start, place, known)?,
    };
    Some(Pair {
        name,
        separator,
        value: text.get(value_start..value_end)?,
        value_start,
        value_end,
        is_enclosed,
        is_list: list_end.is_some(),
    })
}

impl Pair<'_> {
    fn holds_a_credential(&self, place: Place) -> bool {
        let is_named = self.is_list
            || is_credential_key(self.name)
            || (place.is_list() && js::test(&SIGNATURE_NAME, self.name));
        // A switch, not a secret: `TrustServerCertificate=true`.
        let is_switch = place != Place::Text
            && ["true", "false"]
                .iter()
                .any(|word| self.value.eq_ignore_ascii_case(word));
        is_named && !is_image(self.name, self.separator) && !is_switch && !self.is_exempt()
    }

    /// Whether the value begins the cookies of a header: `Cookie: a=1; b=2`.
    fn is_cookie_header(&self) -> bool {
        self.separator.contains(':') && self.name.to_ascii_lowercase().ends_with("cookie")
    }

    /// Whether the value is the scheme an authorization header names before its credential
    /// (`Authorization: Token X`).
    fn is_authorization_scheme(&self) -> bool {
        self.separator.contains(':')
            && self.value.starts_with(|c: char| c.is_ascii_alphabetic())
            && self
                .value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            && self.name.to_ascii_lowercase().ends_with("authorization")
    }

    fn is_exempt(&self) -> bool {
        let quoted = self
            .value
            .trim_start_matches('\\')
            .strip_prefix('"')
            .filter(|_| self.is_enclosed && self.value.starts_with('\\'));
        match quoted {
            Some(inner) => {
                let inner = inner.strip_suffix('"').unwrap_or(inner);
                is_exempt_value(&format!("\"{}\"", inner.trim_end_matches('\\')))
            }
            None => is_exempt_value(self.value),
        }
    }
}

/// Where the credential ends that follows a header's scheme ending at byte `scheme_end`: there,
/// when it is masked already or a pair of its own.
fn credential_end(text: &str, scheme_end: usize, known: &mut KnownValues) -> usize {
    let start = run_end(text, scheme_end, is_blank);
    let is_masked = text
        .get(start..)
        .is_some_and(|rest| rest.starts_with(REDACTED_PREFIX));
    if start == scheme_end || is_masked || pair_at(text, start, Place::Text, true, known).is_some()
    {
        return scheme_end;
    }
    let end = known.end(text, start, Place::Text);
    if end > start {
        end
    } else {
        scheme_end
    }
}

fn is_cookie_char(c: char) -> bool {
    !js::is_space(c) && !matches!(c, ';' | '"' | '\'' | '\\')
}

/// Where the last item ends of a list without brackets whose first one ends at byte `end`:
/// `a,b`, and `a=1; b=2` in a header of cookies. Another pair is no item (`a,user=bob`).
fn last_item_end(
    text: &str,
    mut end: usize,
    is_cookie_header: bool,
    known: &mut KnownValues,
) -> usize {
    loop {
        let (start, item_end) = match char_at(text, end) {
            Some(',') => {
                let start = end + 1;
                if pair_at(text, start, Place::Text, true, known).is_some() {
                    return end;
                }
                (start, known.end(text, start, Place::Text))
            }
            Some(';' | '&') if is_cookie_header => {
                let start = run_end(text, end + 1, is_blank);
                (start, run_end(text, start, is_cookie_char))
            }
            _ => return end,
        };
        if item_end == start {
            return end;
        }
        end = item_end;
    }
}

/// Every pair of `text` whose name says that its value is a credential, with that value masked.
pub(crate) fn mask_inline_pairs(text: &str) -> (String, usize) {
    let mut out = String::with_capacity(text.len());
    let mut count = 0;
    let mut last = 0;
    let mut position = 0;
    // Where the value begins that is looked into, and where the outermost such value ends.
    let mut value_begins: Option<usize> = None;
    let mut inside_until = 0;
    let mut known = KnownValues::default();
    while position <= text.len() {
        let at_start = (position == 0).then_some((Place::Text, 0));
        let at_value = value_begins
            .filter(|begins| *begins == position)
            .map(|begins| match char_before(text, begins) {
                Some(c) if is_blank(c) => (Place::SpacedValue, 0),
                _ => (Place::Value, 0),
            });
        let is_inside = position < inside_until;
        let found = [at_start, at_value, place_at(text, position)]
            .into_iter()
            .flatten()
            .find_map(|(place, length)| {
                pair_at(text, position + length, place, is_inside, &mut known)
                    .map(|pair| (place, pair))
            });
        let Some((place, pair)) = found else {
            match char_at(text, position) {
                Some(c) => position += c.len_utf8(),
                None => break,
            }
            continue;
        };
        if pair.holds_a_credential(place) {
            let end = if pair.is_authorization_scheme() {
                credential_end(text, pair.value_end, &mut known)
            } else if pair.is_enclosed || place.is_list() {
                pair.value_end
            } else {
                last_item_end(text, pair.value_end, pair.is_cookie_header(), &mut known)
            };
            out.push_str(text.get(last..pair.value_start).unwrap_or_default());
            out.push_str(REDACTED_MARKER);
            // It belongs to the escaped quote behind the value.
            if !pair.is_enclosed && char_before(text, end) == Some('\\') {
                out.push('\\');
            }
            count += 1;
            last = end;
            position = end;
        } else {
            position = pair.value_start;
            inside_until = inside_until.max(pair.value_end);
            // What follows `scheme:` is a host and a path, and no name of a setting.
            value_begins = (!pair.value.starts_with("//")).then_some(position);
        }
    }
    out.push_str(text.get(last..).unwrap_or_default());
    (out, count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[track_caller]
    fn assert_masked(text: &str, masked: &str, count: usize) {
        assert_eq!(
            mask_inline_pairs(text),
            (masked.to_string(), count),
            "{text}"
        );
        // What a machine masked is masked again by the server, and stays as it is.
        assert_eq!(
            mask_inline_pairs(masked),
            (masked.to_string(), 0),
            "{masked}"
        );
    }

    #[test]
    fn the_signature_rule_compiles() {
        assert!(SIGNATURE_NAME.is_some());
    }

    #[test]
    fn a_pair_of_an_address_is_judged_by_its_own_name() {
        for (text, masked, count) in [
            (
                "/reset?token=a1&page=2",
                "/reset?token=[redacted]&page=2",
                1,
            ),
            (
                "https://h.example.com/cb?state=x&client_secret=a,b)c;d&refresh_token=e#top",
                "https://h.example.com/cb?state=x&client_secret=[redacted]&refresh_token=[redacted]",
                2,
            ),
            (
                "/blob?sv=1&sig=a%2Fb&se=2",
                "/blob?sv=1&sig=[redacted]&se=2",
                1,
            ),
            (
                "/o?X-Amz-Signature=ab12&x=1",
                "/o?X-Amz-Signature=[redacted]&x=1",
                1,
            ),
            (
                r#"{"url":"/reset?a=1\u0026token\u003da1\u0026page=2"}"#,
                r#"{"url":"/reset?a=1\u0026token\u003d[redacted]\u0026page=2"}"#,
                1,
            ),
            (
                r#"{\"url\":\"/reset?token=a1\\u0026page=2\"}"#,
                r#"{\"url\":\"/reset?token=[redacted]\\u0026page=2\"}"#,
                1,
            ),
            (
                "/a?b=1&amp;token=a1&amp;c=2",
                "/a?b=1&amp;token=[redacted]&amp;c=2",
                1,
            ),
            (
                "/u?user[password]=a1&user%5Btoken%5D=b2&user[name]=bob",
                "/u?user[password]=[redacted]&user%5Btoken%5D=[redacted]&user[name]=bob",
                2,
            ),
            (
                "/login?next=/reset?token=a1&lang=en",
                "/login?next=/reset?token=[redacted]&lang=en",
                1,
            ),
            ("/cb#access_token=a1&x=2", "/cb#access_token=[redacted]&x=2", 1),
        ] {
            assert_masked(text, masked, count);
        }
        // A signature is one only there.
        assert_masked("sig=TERM signature=ok", "sig=TERM signature=ok", 0);
    }

    #[test]
    fn a_pair_of_a_connection_string_is_judged_by_its_own_name() {
        for (text, masked) in [
            (
                "Server=db;User Id=sa;Password=a,b&c)d;Encrypt=true",
                "Server=db;User Id=sa;Password=[redacted];Encrypt=true",
            ),
            (
                "Server=db; User Id=sa; Password=a,b; Encrypt=true",
                "Server=db; User Id=sa; Password=[redacted]; Encrypt=true",
            ),
            (
                "Driver=x;Pwd={a;b};Database=shop",
                "Driver=x;Pwd=[redacted];Database=shop",
            ),
            (
                "Driver=x;Pwd=\"a;b\";Database=shop",
                "Driver=x;Pwd=[redacted];Database=shop",
            ),
            (
                r#""cs":"Server=db;Password=\"a;b\";Encrypt=true""#,
                r#""cs":"Server=db;Password=[redacted];Encrypt=true""#,
            ),
            (
                "jdbc:sqlserver://db:1433;user=sa;password=a1;encrypt=true",
                "jdbc:sqlserver://db:1433;user=sa;password=[redacted];encrypt=true",
            ),
            (
                "SharedAccessSignature=sv=1&sig=a%3D;BlobEndpoint=https://x.example.com",
                "SharedAccessSignature=sv=1&sig=[redacted];BlobEndpoint=https://x.example.com",
            ),
            (
                "Endpoint=sb://x.example.com/;SharedAccessKeyName=app;SharedAccessKey=a1=",
                "Endpoint=sb://x.example.com/;SharedAccessKeyName=app;SharedAccessKey=[redacted]",
            ),
        ] {
            assert_masked(text, masked, 1);
        }
        let switches = "Server=db;TrustServerCertificate=True;Encrypt=false";
        assert_masked(switches, switches, 0);
    }

    #[test]
    fn the_value_of_a_harmless_pair_is_looked_into() {
        for (text, masked) in [
            (
                "--env=DB_PASSWORD=a1 --name web",
                "--env=DB_PASSWORD=[redacted] --name web",
            ),
            (
                "JAVA_OPTS=-Ddb.password=a1 -Xmx1g",
                "JAVA_OPTS=-Ddb.password=[redacted] -Xmx1g",
            ),
            (
                "msg=\"cannot connect, password: a1\"",
                "msg=\"cannot connect, password: [redacted]\"",
            ),
            ("error: password: a1", "error: password: [redacted]"),
            ("denied: password=a1", "denied: password=[redacted]"),
            ("opts={token:a1}", "opts={token:[redacted]}"),
            ("a=b=c=token=a1", "a=b=c=token=[redacted]"),
            (
                "url: https://h.example.com/?token=a1",
                "url: https://h.example.com/?token=[redacted]",
            ),
            (
                r#"{"msg":"login password=\"a 1\" sent"}"#,
                r#"{"msg":"login password=[redacted] sent"}"#,
            ),
            (
                r#"{"msg":"login password=\"a1"}"#,
                r#"{"msg":"login password=[redacted]"}"#,
            ),
        ] {
            assert_masked(text, masked, 1);
        }
    }

    #[test]
    fn an_authorization_header_is_masked_with_its_scheme() {
        for (text, masked, count) in [
            (
                r#"curl -H "Authorization: Token a1" -o x"#,
                r#"curl -H "Authorization: [redacted]" -o x"#,
                1,
            ),
            (
                r#"{"cmd":"curl -H \"proxy-authorization: ApiKey a1==\" x"}"#,
                r#"{"cmd":"curl -H \"proxy-authorization: [redacted]\" x"}"#,
                1,
            ),
            (
                "authorization: Token token=\"a1\"",
                "authorization: [redacted] token=[redacted]",
                2,
            ),
            (
                "authorization: Basic [redacted]",
                "authorization: [redacted] [redacted]",
                1,
            ),
            (
                "GET /x?authorization=a1 HTTP/1.1",
                "GET /x?authorization=[redacted] HTTP/1.1",
                1,
            ),
        ] {
            assert_masked(text, masked, count);
        }
    }

    #[test]
    fn a_list_is_masked_with_all_its_items() {
        for (text, masked) in [
            (
                "config passwords=[a1, b2] user=bob",
                "config passwords=[redacted] user=bob",
            ),
            (
                "map[Accept:[*/*] X-Api-Key:[a1 b2] User-Agent:[curl]]",
                "map[Accept:[*/*] X-Api-Key:[redacted] User-Agent:[curl]]",
            ),
            (
                "x passwords=['a,1', \"b]2\"] user=bob",
                "x passwords=[redacted] user=bob",
            ),
            ("x tokens=[a1 b2] user=bob", "x tokens=[redacted] user=bob"),
            (
                "export API_KEYS=(a1 b2); ls",
                "export API_KEYS=[redacted]; ls",
            ),
            (
                "--set 'auth.passwords={a1,b2},replicas=2'",
                "--set 'auth.passwords=[redacted],replicas=2'",
            ),
            (
                "json.passwords[0] = \"a1\"; json.users[0] = \"bob\";",
                "json.passwords[0] = [redacted]; json.users[0] = \"bob\";",
            ),
            ("API_KEYS=a1,b2,c3 PORT=80", "API_KEYS=[redacted] PORT=80"),
            (
                "-o username=bob,password=a1,uid=1000,ro",
                "-o username=bob,password=[redacted],uid=1000,ro",
            ),
            (
                "-H 'Cookie: theme=a1; sid=b2' https://h.example.com",
                "-H 'Cookie: [redacted]' https://h.example.com",
            ),
        ] {
            assert_masked(text, masked, 1);
        }
        for text in [
            "x passwords=[] tokens={} user=bob",
            "resources=[secrets, pods] verbs=[get]",
            "tokens=512 oauthScopes=[read, write]",
        ] {
            assert_masked(text, text, 0);
        }
    }

    #[test]
    fn what_holds_no_credential_stays_as_it_is() {
        for text in [
            "",
            "GET /items?page=2&sort=name",
            "a;b;c",
            "user@host",
            "x image: auth:1.2.3 time=12:30:01 addr=auth:5432",
            "image=registry.example.com/auth:1.2.3",
            "--feature-gates=RotateKubeletServerCertificate=true",
            "error=ou_auth::token::expired at=f(auth::check)",
            "if (a?token:b) x=token==y",
            "https://auth.example.com/a=1",
            r#"password=\"\" token="""#,
            "Password=;Token=",
            "?&;#=",
        ] {
            assert_masked(text, text, 0);
        }
    }
}
