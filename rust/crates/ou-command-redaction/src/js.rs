//! What JavaScript's strings and regular expressions mean, where Rust's differ: the redactors are
//! ports of TypeScript, and their answers must not change in the move.
//!
//! - [`regex`] compiles a JavaScript regular expression's source as fancy-regex reads it: `\s` is
//!   JavaScript's white space (U+FEFF but not U+0085), `\d`, `\w` and `\b` are ASCII, `.` stops
//!   at every line terminator (`\r`, U+2028 and U+2029 too), a `[`, `&` or `~` inside a class
//!   is a character, as in JavaScript, not the start of a nested class or a set operation, and
//!   the `i` flag folds ASCII letters only: without the `u` flag JavaScript never matches `s` to
//!   `ſ` (U+017F) or `k` to the Kelvin sign (U+212A), which Unicode case folding does.
//! - [`trim`], [`trim_end`] and [`is_space`] are `String.prototype.trim`'s white space.
//! - [`replace_all`] is `String.prototype.replace` with a global expression and a function.

use fancy_regex::{Captures, Regex, RegexBuilder};

/// JavaScript's white space and line terminators, as the members of a character class.
const SPACE_MEMBERS: &str = r"\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

/// What a regex rule could not do: the expression did not compile, or ran past its backtracking
/// limit. A redactor that meets one withholds the text rather than pass it on unread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Unreadable;

/// Whether `c` is white space to JavaScript (`\s`, and what `trim` removes).
pub(crate) fn is_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

/// `String.prototype.trim`.
pub(crate) fn trim(text: &str) -> &str {
    text.trim_matches(is_space)
}

/// `String.prototype.trimEnd`.
pub(crate) fn trim_end(text: &str) -> &str {
    text.trim_end_matches(is_space)
}

/// `String.prototype.trimStart`.
pub(crate) fn trim_start(text: &str) -> &str {
    text.trim_start_matches(is_space)
}

/// A JavaScript word character (`\w` without the `u` flag).
pub(crate) fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// An ASCII letter and its other case, as JavaScript's `i` flag without `u` matches it.
fn both_cases(c: char) -> Option<String> {
    c.is_ascii_alphabetic()
        .then(|| format!("{}{}", c.to_ascii_lowercase(), c.to_ascii_uppercase()))
}

/// The other case of the ASCII letters in the class range `low-high`, as ranges.
fn other_case_ranges(low: char, high: char) -> String {
    let mut out = String::new();
    for (from, to, shift_up) in [('a', 'z', true), ('A', 'Z', false)] {
        let (start, end) = (low.max(from), high.min(to));
        if start <= end {
            let (start, end) = if shift_up {
                (start.to_ascii_uppercase(), end.to_ascii_uppercase())
            } else {
                (start.to_ascii_lowercase(), end.to_ascii_lowercase())
            };
            out.push(start);
            out.push('-');
            out.push(end);
        }
    }
    out
}

/// The source of a JavaScript regular expression, rewritten for fancy-regex (see the module),
/// with the `i` flag's ASCII case folding written out when `case_insensitive`:
/// every letter outside a class becomes a class of its two cases, and a class gains the other
/// case of each letter and letter range it holds (a negated one excludes both).
pub(crate) fn translate_with(source: &str, case_insensitive: bool) -> String {
    let mut out = String::with_capacity(source.len() + 16);
    let mut index = 0;
    let mut in_class = false;
    let mut class_start = false;
    // Inside a class: the other cases to add before it closes, the last single literal (which a
    // `-` may make the start of a range), and whether a `-` follows it.
    let mut class_extra = String::new();
    let mut last_literal: Option<char> = None;
    let mut range_dash = false;
    while let Some(c) = source.get(index..).and_then(|rest| rest.chars().next()) {
        let rest = source.get(index..).unwrap_or_default();
        if !in_class && rest.starts_with(r"[\s\S]") {
            out.push_str("(?s:.)");
            index += r"[\s\S]".len();
            continue;
        }
        // A named group's name is no text to fold.
        if !in_class && rest.starts_with("(?<") {
            if let Some(name_start) = rest.get(3..).and_then(|name| name.chars().next()) {
                if name_start.is_ascii_alphabetic() {
                    let name_end = rest.find('>').map_or(rest.len(), |end| end + 1);
                    out.push_str(rest.get(..name_end).unwrap_or_default());
                    index += name_end;
                    continue;
                }
            }
        }
        index += c.len_utf8();
        if c == '\\' {
            let Some(next) = source.get(index..).and_then(|rest| rest.chars().next()) else {
                out.push('\\');
                break;
            };
            index += next.len_utf8();
            match (in_class, next) {
                (false, 's') => out.push_str(&format!("[{SPACE_MEMBERS}]")),
                (false, 'S') => out.push_str(&format!("[^{SPACE_MEMBERS}]")),
                (false, 'd') => out.push_str("[0-9]"),
                (false, 'D') => out.push_str("[^0-9]"),
                (false, 'w') => out.push_str("[A-Za-z0-9_]"),
                (false, 'W') => out.push_str("[^A-Za-z0-9_]"),
                // JavaScript's word boundary is ASCII; fancy-regex's is Unicode.
                (false, 'b') => out.push_str(
                    "(?:(?<![A-Za-z0-9_])(?=[A-Za-z0-9_])|(?<=[A-Za-z0-9_])(?![A-Za-z0-9_]))",
                ),
                (false, 'B') => out.push_str(
                    "(?:(?<![A-Za-z0-9_])(?![A-Za-z0-9_])|(?<=[A-Za-z0-9_])(?=[A-Za-z0-9_]))",
                ),
                (true, 's') => out.push_str(SPACE_MEMBERS),
                (true, 'd') => out.push_str("0-9"),
                (true, 'w') => out.push_str("A-Za-z0-9_"),
                (_, '/') => out.push('/'),
                (_, 'u') => {
                    let hex = source.get(index..index + 4).unwrap_or_default();
                    index += hex.len();
                    out.push_str(&format!(r"\x{{{hex}}}"));
                }
                (_, 'x') => {
                    let hex = source.get(index..index + 2).unwrap_or_default();
                    index += hex.len();
                    out.push_str(&format!(r"\x{{{hex}}}"));
                }
                (_, other) => {
                    out.push('\\');
                    out.push(other);
                }
            }
            class_start = false;
            if let Some(single) = last_literal.take() {
                class_extra.push_str(&both_cases(single).unwrap_or_default());
            }
            range_dash = false;
            continue;
        }
        if in_class {
            let keeps_start = c == '^' && class_start;
            match c {
                ']' if !class_start => {
                    in_class = false;
                    if let Some(single) = last_literal.take() {
                        class_extra.push_str(&both_cases(single).unwrap_or_default());
                    }
                    out.push_str(&class_extra);
                    class_extra.clear();
                    range_dash = false;
                    out.push(']');
                }
                '[' | '&' | '~' => {
                    out.push('\\');
                    out.push(c);
                }
                '-' if case_insensitive => {
                    let next = source.get(index..).and_then(|rest| rest.chars().next());
                    if last_literal.is_some() && !range_dash && next.is_some_and(|n| n != ']') {
                        // A range: its end comes next.
                        out.push('-');
                        range_dash = true;
                    } else {
                        // A dash of its own, written so that no case added after it joins it.
                        out.push_str(r"\-");
                        if let Some(single) = last_literal.take() {
                            class_extra.push_str(&both_cases(single).unwrap_or_default());
                        }
                        range_dash = false;
                    }
                    class_start = false;
                    continue;
                }
                _ => out.push(c),
            }
            if in_class && case_insensitive && !keeps_start {
                match (range_dash, last_literal.take()) {
                    (true, Some(low)) => {
                        class_extra.push_str(&other_case_ranges(low, c));
                        range_dash = false;
                    }
                    (_, single) => {
                        // A literal: its cases are added once it is known not to start a range.
                        if let Some(single) = single {
                            class_extra.push_str(&both_cases(single).unwrap_or_default());
                        }
                        last_literal = Some(c);
                        range_dash = false;
                    }
                }
            }
            class_start = keeps_start;
            continue;
        }
        match c {
            '[' => {
                in_class = true;
                class_start = true;
                last_literal = None;
                range_dash = false;
                out.push('[');
            }
            '.' => out.push_str(r"[^\n\r\x{2028}\x{2029}]"),
            _ => match both_cases(c).filter(|_| case_insensitive) {
                Some(cases) => {
                    out.push('[');
                    out.push_str(&cases);
                    out.push(']');
                }
                None => out.push(c),
            },
        }
    }
    out
}

/// A JavaScript regular expression (its source and its `i` / `m` flags), compiled; `None` when
/// fancy-regex cannot read it (a test holds every rule to compiling).
pub(crate) fn regex(source: &str, flags: &str) -> Option<Regex> {
    let mut pattern = String::new();
    if flags.contains('m') {
        pattern.push_str("(?m)");
    }
    pattern.push_str(&translate_with(source, flags.contains('i')));
    RegexBuilder::new(&pattern)
        .backtrack_limit(50_000_000)
        .build()
        .ok()
}

/// Whether `regex` matches `text` anywhere; a run past the backtracking limit is a match, which
/// masks more rather than less.
pub(crate) fn test(regex: &Option<Regex>, text: &str) -> bool {
    match regex {
        Some(regex) => regex.is_match(text).unwrap_or(true),
        None => true,
    }
}

/// `text.replace(regex, fn)` for a global expression: every match, left to right and never
/// overlapping, replaced by what `replace` returns for it (`None` keeps the match as it is).
pub(crate) fn replace_all(
    regex: &Option<Regex>,
    text: &str,
    mut replace: impl FnMut(&Captures<'_, str>) -> Option<String>,
) -> Result<String, Unreadable> {
    let Some(regex) = regex else {
        return Err(Unreadable);
    };
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for captures in regex.captures_iter(text) {
        let captures = captures.map_err(|_| Unreadable)?;
        let Some(whole) = captures.get(0) else {
            continue;
        };
        out.push_str(text.get(last..whole.start()).unwrap_or_default());
        match replace(&captures) {
            Some(replacement) => out.push_str(&replacement),
            None => out.push_str(whole.as_str()),
        }
        last = whole.end();
    }
    out.push_str(text.get(last..).unwrap_or_default());
    Ok(out)
}

/// Whether `c` ends a line to a JavaScript regular expression (`.` stops at it, `/m`'s `^` and
/// `$` match next to it).
pub(crate) fn is_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// `text.replace(regex, fn)` for a `/gm` expression whose every match lies inside one line: the
/// expression, written with `^` and `$` for a line's ends, is run on each line on its own, and
/// the line terminators are kept as they were.
pub(crate) fn replace_lines(
    regex: &Option<Regex>,
    text: &str,
    mut replace: impl FnMut(&Captures<'_, str>) -> Option<String>,
) -> Result<String, Unreadable> {
    let mut out = String::with_capacity(text.len());
    let mut start = 0;
    for (at, c) in text.char_indices().filter(|(_, c)| is_line_terminator(*c)) {
        out.push_str(&replace_all(
            regex,
            text.get(start..at).unwrap_or_default(),
            &mut replace,
        )?);
        out.push(c);
        start = at + c.len_utf8();
    }
    out.push_str(&replace_all(
        regex,
        text.get(start..).unwrap_or_default(),
        &mut replace,
    )?);
    Ok(out)
}

/// Group `index` of a match, or "" when it did not take part (JavaScript's `undefined`).
pub(crate) fn group<'t>(captures: &Captures<'t, str>, index: usize) -> &'t str {
    captures.get(index).map_or("", |m| m.as_str())
}

/// `str.slice(-1)`-style helpers read text by characters, as JavaScript reads short ASCII
/// strings; `char_len` is a string's length as JavaScript counts it (UTF-16 code units).
pub(crate) fn char_len(text: &str) -> usize {
    text.encode_utf16().count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn javascript_classes_read_as_javascript_reads_them() {
        assert_eq!(
            translate_with(r"[\s,]", false),
            format!("[{SPACE_MEMBERS},]")
        );
        assert_eq!(translate_with(r"a\/b", false), "a/b");
        assert_eq!(
            translate_with(r#"[^\s"'#:{}[\],]"#, false)
                .matches(r"\[")
                .count(),
            1
        );
        assert_eq!(translate_with(r"[;&|]", false), r"[;\&|]");
        assert_eq!(translate_with(r"[\s\S]*?", false), "(?s:.)*?");
        let dot = regex(r"^a.b$", "");
        assert!(!test(&dot, "a\rb"));
        assert!(test(&dot, "a b"));
        assert!(trim("\u{FEFF} x \u{2028}") == "x");
        assert_eq!(trim("\u{85}x"), "\u{85}x");
    }

    #[test]
    fn the_i_flag_folds_ascii_letters_only_as_javascript_does() {
        assert_eq!(translate_with("ab", true), "[aA][bB]");
        assert_eq!(translate_with("[a-z_]", true), "[a-z_A-Z]");
        assert_eq!(translate_with("[^c-x0-9]", true), "[^c-x0-9C-X]");
        // A dash of its own stays one, whatever is added after it.
        assert_eq!(translate_with("[-x]", true), r"[\-xxX]");
        assert_eq!(translate_with("[x-]", true), r"[x\-xX]");
        assert_eq!(translate_with("[a-cx]", true), "[a-cxA-CxX]");
        assert_eq!(translate_with("[-_./]", true), r"[\-_./]");
        assert_eq!(
            translate_with(r"\s\x41", true),
            format!("[{SPACE_MEMBERS}]\\x{{41}}")
        );
        assert_eq!(translate_with("(?<key>k)", true), "(?<key>[kK])");
        let secret = regex("secret", "i");
        for text in ["secret", "SECRET", "SeCrEt"] {
            assert!(test(&secret, text), "{text}");
        }
        // JavaScript's `/secret/i` never matches a long s, nor `/k/i` the Kelvin sign.
        assert!(!test(&secret, "\u{17F}ecret"));
        assert!(!test(&regex("key", "i"), "\u{212A}ey"));
        // ...and so a key a negative look-ahead must see the end of is read as JavaScript reads it.
        let pass = regex("dbpass(?![a-z])", "i");
        assert!(test(&pass, "dbpass\u{17F}"));
        assert!(!test(&pass, "dbpassword"));
        assert!(!test(&pass, "DBPASSWORD"));
    }
}
