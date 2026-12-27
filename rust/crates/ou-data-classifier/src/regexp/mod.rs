//! JavaScript regular expressions, matched as JavaScript matches them.
//!
//! The detectors are the patterns Node ran: each stands apart from longer tokens with a
//! look-behind and a look-ahead, the cards' refer back to the separator their first group ends
//! with, and one reads Unicode classes. Rust's `regex` has none of these, so [`Regex`] reads a
//! pattern as it is written and finds what V8 finds, over a text of UTF-16 code units: the same
//! match, at the same place.
//!
//! For the patterns of this crate alone. A project's own pattern is matched by what the caller
//! passes in (`custom_data_type_detector`).

pub mod character_set;
mod matcher;
pub mod parser;
mod program;
pub mod syntax;
pub mod unicode;

use crate::js::{JsStr, JsString};
use matcher::{next_place, Matcher};
use parser::{parse_pattern, PatternError, PatternFlags};
use program::Program;

/// A compiled pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Regex {
    source: String,
    flags: String,
    /// None for a pattern that matches nothing ([`Regex::built_in`]). Boxed: a detector holds its
    /// pattern beside much smaller things.
    program: Option<Box<Program>>,
}

/// A match: where it is in the text, and where its groups are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegexMatch {
    /// Where it starts (`match.index`).
    pub start: usize,
    /// Where it ends.
    pub end: usize,
    /// Each group's place, the first group first; none for one that captured nothing.
    groups: Vec<Option<(usize, usize)>>,
}

impl RegexMatch {
    /// `match[group]`: where a group is, the whole match for 0.
    pub fn group(&self, group: usize) -> Option<(usize, usize)> {
        match group.checked_sub(1) {
            None => Some((self.start, self.end)),
            Some(index) => self.groups.get(index).copied().flatten(),
        }
    }
}

impl Regex {
    /// `new RegExp(source, flags)`.
    pub fn new(source: &str, flags: &str) -> Result<Self, PatternError> {
        let units: Vec<u16> = source.encode_utf16().collect();
        let pattern_flags = PatternFlags::read(flags);
        let parsed = parse_pattern(&units, pattern_flags)?;
        Ok(Self {
            source: source.to_string(),
            flags: flags.to_string(),
            program: Some(Box::new(program::compile(&parsed, pattern_flags)?)),
        })
    }

    /// A pattern of this crate, known to compile: one that did not would match nothing, which
    /// the crate's tests hold each to ([`Regex::is_compiled`]).
    pub(crate) fn built_in(source: &str, flags: &str) -> Self {
        Self::new(source, flags).unwrap_or_else(|_| Self {
            source: source.to_string(),
            flags: flags.to_string(),
            program: None,
        })
    }

    /// Whether the pattern compiled.
    #[cfg(any(test, feature = "testkit"))]
    pub fn is_compiled(&self) -> bool {
        self.program.is_some()
    }

    /// `pattern.source`
    pub fn source(&self) -> &str {
        &self.source
    }

    /// `pattern.flags`
    pub fn flags(&self) -> &str {
        &self.flags
    }

    /// `pattern.test(text)` for a pattern without the `g` flag: whether it matches anywhere.
    pub fn is_match(&self, text: JsStr<'_>) -> bool {
        self.program
            .as_deref()
            .is_some_and(|program| Matcher::new(program, text.units()).find(0).is_some())
    }

    /// The first match.
    pub fn find(&self, text: JsStr<'_>) -> Option<RegexMatch> {
        self.find_iter(text).next()
    }

    /// `text.matchAll(pattern)`: every match, each from where the one before it ended.
    pub fn find_iter<'a>(&'a self, text: JsStr<'a>) -> impl Iterator<Item = RegexMatch> + 'a {
        let mut matcher = self.program.as_deref().map(|program| {
            (
                program.groups,
                program.unicode,
                Matcher::new(program, text.units()),
            )
        });
        let length = text.len();
        let mut from = 0;
        std::iter::from_fn(move || {
            let (groups, unicode, matcher) = matcher.as_mut()?;
            if from > length {
                return None;
            }
            let (start, end) = matcher.find(from)?;
            // A match of nothing: the next is looked for one character on.
            from = if end == start {
                next_place(text.units(), end, *unicode)
            } else {
                end
            };
            Some(RegexMatch {
                start,
                end,
                groups: (1..*groups).map(|group| matcher.group(group)).collect(),
            })
        })
    }

    /// How many steps finding every match in a text takes, as `matchAll` reads it: what the tests
    /// hold to a bound in line with the text's length.
    #[cfg(test)]
    pub(crate) fn work_to_find_all(&self, text: JsStr<'_>) -> usize {
        let Some(program) = self.program.as_deref() else {
            return 0;
        };
        let mut matcher = Matcher::new(program, text.units());
        let mut from = 0;
        while from <= text.len() {
            let Some((start, end)) = matcher.find(from) else {
                break;
            };
            from = if end == start {
                next_place(text.units(), end, program.unicode)
            } else {
                end
            };
        }
        matcher.work()
    }

    /// Where every match is, found with every state that came to nothing remembered from the
    /// first: what the tests hold to the matches found without.
    #[cfg(test)]
    pub(crate) fn spans_remembering(&self, text: JsStr<'_>) -> Vec<(usize, usize)> {
        let Some(program) = self.program.as_deref() else {
            return Vec::new();
        };
        let mut matcher = Matcher::new(program, text.units()).remembering_at_once();
        let mut spans = Vec::new();
        let mut from = 0;
        while from <= text.len() {
            let Some((start, end)) = matcher.find(from) else {
                break;
            };
            spans.push((start, end));
            from = if end == start {
                next_place(text.units(), end, program.unicode)
            } else {
                end
            };
        }
        spans
    }

    /// `text.replace(pattern, (...) => with(match))` for a pattern with the `g` flag.
    pub fn replace_all(
        &self,
        text: JsStr<'_>,
        mut with: impl FnMut(&RegexMatch) -> JsString,
    ) -> JsString {
        let mut replaced = JsString::with_capacity(text.len());
        let mut copied_up_to = 0;
        for found in self.find_iter(text) {
            replaced.push(text.slice(copied_up_to, found.start));
            replaced.push(with(&found).as_js());
            copied_up_to = found.end;
        }
        replaced.push(text.slice_from(copied_up_to));
        replaced
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `(start, end, groups)` of every match.
    type Found = Vec<(usize, usize, Vec<Option<(usize, usize)>>)>;

    #[test]
    fn groups_in_groups_as_deep_as_they_are_read_match_on_a_servers_stack() -> std::io::Result<()> {
        for (open, close) in [("(", ")"), ("(?:b|", ")"), ("(?=", ")"), ("(?:", ")?")] {
            let nested = |levels: usize| {
                let pattern = format!("{}a{}", open.repeat(levels), close.repeat(levels));
                let work = move || {
                    let text = JsString::from("aa");
                    Regex::new(&pattern, "").map(|regex| regex.is_match(text.as_js()))
                };
                let thread = std::thread::Builder::new().stack_size(2 * 1024 * 1024);
                match thread.spawn(work)?.join() {
                    Ok(is_match) => Ok::<_, std::io::Error>(is_match),
                    Err(panic) => std::panic::resume_unwind(panic),
                }
            };
            assert_eq!(nested(256)?, Ok(true), "{open}");
            assert!(nested(100_000)?.is_err(), "{open}");
        }
        Ok(())
    }

    fn found(source: &str, flags: &str, text: &str) -> Result<Found, PatternError> {
        let regex = Regex::new(source, flags)?;
        let text = JsString::from(text);
        let free: Found = regex
            .find_iter(text.as_js())
            .map(|found| (found.start, found.end, found.groups))
            .collect();
        // The same, every state that came to nothing remembered from the first.
        let mut remembering = Found::new();
        if let Some(program) = regex.program.as_deref() {
            let mut matcher = Matcher::new(program, text.units()).remembering_at_once();
            let mut from = 0;
            while from <= text.units().len() {
                let Some((start, end)) = matcher.find(from) else {
                    break;
                };
                let groups = (1..program.groups).map(|group| matcher.group(group));
                remembering.push((start, end, groups.collect()));
                from = if end == start {
                    next_place(text.units(), end, program.unicode)
                } else {
                    end
                };
            }
        }
        assert_eq!(free, remembering, "/{source}/{flags} on {text}");
        Ok(free)
    }

    fn spans(source: &str, flags: &str, text: &str) -> Vec<(usize, usize)> {
        found(source, flags, text)
            .map(|found| found.iter().map(|found| (found.0, found.1)).collect())
            .unwrap_or_default()
    }

    #[test]
    fn the_first_choice_that_matches_wins() {
        assert_eq!(spans("a|ab", "g", "ab"), [(0, 1)]);
        assert_eq!(spans("(?:a|ab)c", "g", "abc"), [(0, 3)]);
        assert_eq!(spans("a{1,3}", "g", "aaaa"), [(0, 3), (3, 4)]);
        assert_eq!(spans("a{1,3}?", "g", "aaa"), [(0, 1), (1, 2), (2, 3)]);
        assert_eq!(spans("a{1,3}?b", "g", "aaab"), [(0, 4)]);
        assert_eq!(spans("a{2}(?:b{0,2}c){1,2}", "g", "aabcbbbc"), [(0, 4)]);
        assert_eq!(spans("(?:ab){0,2}?c", "g", "ababc"), [(0, 5)]);
        assert_eq!(spans("x*", "g", "axx"), [(0, 0), (1, 3), (3, 3)]);
        assert_eq!(spans("(?:a|b)+", "g", "cabbac"), [(1, 5)]);
        // Unbounded repeats, read a character a turn: V8's answers.
        assert_eq!(spans("a+?b|a*c", "g", "aaab aac"), [(0, 4), (5, 8)]);
        assert_eq!(spans("(?:a*)*b", "g", "aaab ab"), [(0, 4), (5, 7)]);
        assert_eq!(spans("(?:a|ab)*c", "g", "ababc abac"), [(0, 5), (6, 10)]);
        assert_eq!(spans("[a-c]{2,}d", "g", "abcd ad aad"), [(0, 4), (8, 11)]);
    }

    #[test]
    fn a_pattern_gives_back_what_a_look_ahead_asks_for() {
        // Three digits at most, and no digit after them: none of four, two of "12a".
        assert_eq!(
            spans("(?<![0-9])[0-9]{1,3}(?![0-9])", "g", "1234 12a"),
            [(5, 7)]
        );
        // The group is given back where the longer match ends in a longer token.
        assert_eq!(
            spans("[0-9]{2}(?:-[0-9]{2})?(?![0-9])", "g", "12-345"),
            [(0, 2), (4, 6)]
        );
        assert_eq!(spans("a(?=b)", "g", "abac"), [(0, 1)]);
        assert_eq!(spans("(?:a|ab)(?!b)", "g", "ab"), [(0, 2)]);
    }

    #[test]
    fn a_look_behind_is_read_from_its_end() {
        assert_eq!(
            spans("(?<=key: {0,2})[0-9]{2}", "g", "key:  12 key 34"),
            [(6, 8)]
        );
        assert_eq!(
            spans("(?<=(?<![a-z])(?:cvv2?|id)=)[0-9]", "gi", "xid=1 CVV2=2"),
            [(11, 12)]
        );
        assert_eq!(spans("(?<!(?<!x)a)b", "g", "ab xab b"), [(5, 6), (7, 8)]);
        assert_eq!(spans("(?<=^|;)a", "g", "a;a a"), [(0, 1), (2, 3)]);
    }

    #[test]
    fn a_back_reference_reads_what_its_group_captured() {
        assert_eq!(
            found(
                "[0-9]{2}([ -])[0-9]{2}\\1[0-9]{2}",
                "g",
                "11-22-33 11-22 33"
            ),
            Ok(vec![(0, 8, vec![Some((2, 3))])])
        );
        // Of two ways a group could be captured, only the one taken is.
        assert_eq!(
            found("(?:a([xy])b\\1|a([xy])c\\2)", "g", "axcx"),
            Ok(vec![(0, 4, vec![None, Some((1, 2))])])
        );
        // A group that captured nothing is written as nothing.
        assert_eq!(found("(a)?b\\1c", "g", "bc"), Ok(vec![(0, 2, vec![None])]));
        // What a group captured is forgotten at each repetition.
        assert_eq!(
            found("(?:(a)|b){2}", "g", "ab"),
            Ok(vec![(0, 2, vec![None])])
        );
    }

    #[test]
    fn case_is_ignored_where_the_flag_says_so() {
        assert_eq!(
            spans("pass(?:word)?[:=]", "gi", "PassWORD= pass:"),
            [(0, 9), (10, 15)]
        );
        assert_eq!(spans("[^a-c]", "gi", "AbCd"), [(3, 4)]);
        assert_eq!(spans("[a-c]", "g", "AbCd"), [(1, 2)]);
    }

    #[test]
    fn a_unicode_pattern_reads_whole_characters() {
        // Two code units a character: one with the u flag, two without it.
        assert_eq!(spans(".", "gu", "\u{1f600}a"), [(0, 2), (2, 3)]);
        assert_eq!(spans(".", "g", "\u{1f600}a"), [(0, 1), (1, 2), (2, 3)]);
        assert_eq!(spans("^\\p{L}{2,4}$", "u", "éa\u{20000}"), [(0, 4)]);
        assert_eq!(spans("(?<!\\p{L})\\p{Nd}{1,3}", "gu", "a1 ٣٤"), [(3, 5)]);
        assert_eq!(spans("(?<=\u{20000})a", "gu", "\u{20000}a"), [(2, 3)]);
        assert_eq!(spans("\\p{L}{1,3}a", "gu", "\u{20000}\u{20000}a"), [(0, 5)]);
        // After a match of nothing, the next is tried past the whole character.
        assert_eq!(spans("", "gu", "\u{1f600}a"), [(0, 0), (2, 2), (3, 3)]);
        assert_eq!(
            spans("", "g", "\u{1f600}a"),
            [(0, 0), (1, 1), (2, 2), (3, 3)]
        );
        assert_eq!(
            spans("\\p{L}*", "gu", "\u{20000}1a"),
            [(0, 2), (2, 2), (3, 4), (4, 4)]
        );
    }

    #[test]
    fn places_are_told_as_javascript_tells_them() {
        assert_eq!(
            spans("\\bcat\\b", "g", "cat concat cat"),
            [(0, 3), (11, 14)]
        );
        assert_eq!(spans("\\Bcat", "g", "cat concat"), [(7, 10)]);
        assert_eq!(spans("^a$", "g", "a\na"), Vec::<(usize, usize)>::new());
        assert_eq!(spans("^a$", "gm", "a\na"), [(0, 1), (2, 3)]);
        assert_eq!(spans("", "g", "ab"), [(0, 0), (1, 1), (2, 2)]);
    }

    #[test]
    fn a_repeat_of_nothing_ends() {
        assert_eq!(spans("(?:a{0,2}|b)*c", "g", "aabc"), [(0, 4)]);
        assert_eq!(spans("(?:a?){0,4}b", "g", "aaab"), [(0, 4)]);
        assert_eq!(spans("(?:)*a", "g", "a"), [(0, 1)]);
    }

    #[test]
    fn what_is_found_is_replaced() {
        let digits = Regex::built_in("([0-9])[0-9]{0,8}", "g");
        let text = JsString::from("a12b345c");
        let replaced = digits.replace_all(text.as_js(), |found| {
            let (start, end) = found.group(1).unwrap_or_default();
            JsString::from(text.as_js().slice(start, end))
        });
        assert_eq!(replaced, "a1b3c");
        assert_eq!(digits.find(text.as_js()).map(|found| found.start), Some(1));
        assert!(digits.is_match(text.as_js()) && !digits.is_match(JsStr::default()));
    }

    #[test]
    fn a_pattern_that_does_not_compile_matches_nothing() {
        let refused = Regex::built_in("(", "g");
        assert!(!refused.is_compiled());
        assert_eq!(refused.source(), "(");
        assert!(!refused.is_match(JsString::from("(").as_js()));
        assert!(Regex::new("(?=(a))", "").is_err());
    }

    /// The steps a pattern takes to find every match in a text, as `matchAll` reads it.
    fn work_of(source: &str, text: &str) -> usize {
        Regex::new(source, "g").map_or(usize::MAX, |regex| {
            regex.work_to_find_all(JsString::from(text).as_js())
        })
    }

    /// Patterns that take exponential or cubic time where every way is tried.
    #[test]
    fn a_text_made_to_take_long_is_read_in_time_in_line_with_it() {
        let started = std::time::Instant::now();
        let long = "a".repeat(20_000);
        let short = "a".repeat(5_000);
        for source in [
            "(?:a|a)*b",
            "(?:a*)*b",
            "(?:a|aa)+$b",
            "a*a*a*a*b",
            "a{0,500}a{0,500}a{0,500}b",
            "(?:a{0,40}a{0,40}){0,20}b",
        ] {
            assert_eq!(spans(source, "g", &long), [], "{source}");
            // Four times the text, about four times the steps, whatever the machine's load: a
            // square would take sixteen.
            let (few, many) = (work_of(source, &short), work_of(source, &long));
            assert!(many <= 5 * few.max(1), "{source}: {few} steps, then {many}");
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(120));
    }
}
