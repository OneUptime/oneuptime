//! The `{{...}}` placeholders of a text and the paths in them, as Node's
//! `Utils/TemplatePlaceholders` and `VMUtil` read them. A text is read once, however many
//! placeholders stand on one line of it.

use crate::js::is_line_terminator;

/// How many dots a key found by [`find_dotted_key`] may have.
const MOST_DOTS_OF_A_KEY: usize = 64;

/// One `{{...}}` of a text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placeholder<'a> {
    /// Where its first `{` is, in bytes.
    pub start: usize,
    /// Just past its last `}`.
    pub end: usize,
    /// All of it, as it is written.
    pub text: &'a str,
    /// What is between the braces, as it is written.
    pub inner: &'a str,
}

/// Each `{{...}}` of `text`, in order: `{{`, the fewest characters, and `}}`, all on one line. A
/// `{{` that nothing closes on its line is text, and so is the rest of that line.
pub fn placeholders(text: &str) -> impl Iterator<Item = Placeholder<'_>> {
    let mut from = 0;
    std::iter::from_fn(move || loop {
        let start = from + text[from..].find("{{")?;
        let inner = start + 2;
        match closing_braces(text, inner) {
            Ok(close) => {
                from = close + 2;
                return Some(Placeholder {
                    start,
                    end: from,
                    text: &text[start..from],
                    inner: &text[inner..close],
                });
            }
            Err(line_end) => from = line_end,
        }
    })
}

/// Where the next `}}` from `from` on is, or else where the line ends that has none. It reads no
/// further than that.
pub fn closing_braces(text: &str, from: usize) -> Result<usize, usize> {
    let mut before = ' ';
    for (offset, character) in text[from..].char_indices() {
        if is_line_terminator(character) {
            return Err(from + offset);
        }
        if character == '}' && before == '}' {
            return Ok(from + offset - 1);
        }
        before = character;
    }
    Err(text.len())
}

/// [`closing_braces`] for a reader that asks at each `{{` of one text. What it found holds for
/// every place before it, so a line is not read again for each `{{` on it.
#[derive(Debug, Default)]
pub struct ClosingBraces {
    /// Where it was asked last, and what it found.
    last: Option<(usize, Result<usize, usize>)>,
}

impl ClosingBraces {
    /// [`closing_braces`] of the same `text` at every call.
    pub fn after(&mut self, text: &str, from: usize) -> Result<usize, usize> {
        match self.last {
            Some((asked, found @ (Ok(at) | Err(at)))) if (asked..=at).contains(&from) => found,
            _ => {
                let found = closing_braces(text, from);
                self.last = Some((from, found));
                found
            }
        }
    }
}

/// What `value_of` has under a key with dots of its own that `parts`, a path split at its dots,
/// spells out from `start` on, and where the path goes on after that key (`VMUtil.findDottedKey`).
/// The shortest such key is taken: `a.b` before `a.b.c`.
pub fn find_dotted_key<T>(
    parts: &[&str],
    start: usize,
    value_of: impl Fn(&str) -> Option<T>,
) -> Option<(T, usize)> {
    let mut key = parts.get(start)?.to_string();
    let rest = parts.iter().enumerate().skip(start + 1);
    for (at, part) in rest.take(MOST_DOTS_OF_A_KEY) {
        key.push('.');
        key.push_str(part);
        if let Some(value) = value_of(&key) {
            return Some((value, at + 1));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inner_of(text: &str) -> Vec<&str> {
        placeholders(text).map(|found| found.inner).collect()
    }

    #[test]
    fn a_placeholder_is_closed_on_its_own_line() {
        let found: Vec<Placeholder<'_>> = placeholders("a {{ b }}, {{{c}}}").collect();
        assert_eq!(
            found,
            [
                Placeholder {
                    start: 2,
                    end: 9,
                    text: "{{ b }}",
                    inner: " b ",
                },
                Placeholder {
                    start: 11,
                    end: 17,
                    text: "{{{c}}",
                    inner: "{c",
                },
            ]
        );
        assert_eq!(inner_of("{{a}}{{}} {{b {{c}} }}"), ["a", "", "b {{c"]);
        assert!(inner_of("{a}} {{b} } {{").is_empty());
        // What nothing closes on its line takes the rest of the line, and no more.
        for line_end in ["\n", "\r", "\u{2028}", "\u{2029}"] {
            assert_eq!(
                inner_of(&format!("{{{{a {{{{b{line_end}}}}} {{{{é}}}}")),
                ["é"]
            );
        }
    }

    #[test]
    fn what_closes_a_placeholder_is_the_same_asked_once_or_at_every_place() {
        for text in [
            "{{{{a}}}}}",
            "{{a {{b\n}} {{c}}",
            "no braces",
            "}}{{a}}\u{2028}{{",
            "{{é}} {{ü",
        ] {
            let places = || text.char_indices().map(|(at, _)| at).chain([text.len()]);
            let mut closing = ClosingBraces::default();
            for from in places().chain(places()) {
                let expected = closing_braces(text, from);
                assert_eq!(closing.after(text, from), expected, "{text:?} from {from}");
            }
        }
    }

    #[test]
    fn many_braces_of_one_line_are_read_in_a_time_in_line_with_their_number() {
        const MANY: usize = 200_000;
        assert_eq!(placeholders(&"{{a}}".repeat(MANY)).count(), MANY);

        let opened = "{".repeat(MANY);
        let mut closing = ClosingBraces::default();
        let is_open = |from| closing.after(&opened, from) == Err(MANY);
        assert!((2..MANY).all(is_open));
    }

    #[test]
    fn a_key_with_dots_is_found_by_the_parts_it_spells() {
        let object = [("a.b", 1), ("a.b.c", 2), ("Release 1.2", 3), ("x..y", 4)];
        let find = |path: &str, start| {
            let parts: Vec<&str> = path.split('.').collect();
            find_dotted_key(&parts, start, |key| {
                object
                    .iter()
                    .find(|(own, _)| *own == key)
                    .map(|(_, value)| *value)
            })
        };
        assert_eq!(find("a.b.c", 0), Some((1, 2)));
        assert_eq!(find("of.Release 1.2.x", 1), Some((3, 3)));
        assert_eq!(find("x..y", 0), Some((4, 3)));
        // A key without a dot is no such key, nor is one the path does not spell in full.
        assert_eq!(find("Release 1", 0), None);
        assert_eq!(find("a", 0), None);
        assert_eq!(find("a.b", 2), None);
    }
}
