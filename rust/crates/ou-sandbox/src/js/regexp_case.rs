//! Which characters match one of another case.
//!
//! JavaScript's `i` flag without the `u` flag is ECMA-262's `Canonicalize`, which upper-cases a
//! character to one character, and never turns one outside ASCII into one inside it. Two
//! characters match when they canonicalize to the same one.
//!
//! Unicode's simple case folding, which the `u` flag asks for, also matches `k` to the Kelvin sign
//! (U+212A), `s` to the long s (U+017F), `ß` to `ẞ` (U+1E9E), `θ` to `ϴ` (U+03F4), `ω` to the ohm
//! sign (U+2126) and `å` to the angstrom sign (U+212B). JavaScript without the `u` flag matches
//! none of them. Such an expression reads UTF-16 code units, and a character outside the Basic
//! Multilingual Plane is two of them with no case: it matches only itself.

use icu_properties::props::ChangesWhenCasemapped;
use icu_properties::CodePointSetData;
use regex_syntax::hir::{ClassUnicode, ClassUnicodeRange};
use std::collections::HashMap;
use std::sync::OnceLock;

/// The last character of the Basic Multilingual Plane: one UTF-16 code unit.
const LAST_ONE_UNIT_CHAR: u32 = 0xFFFF;

/// How characters of another case match: not at all, as JavaScript's `i` flag does without the
/// `u` flag, or with it, as Unicode folds case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CaseMatching {
    Exact,
    JavaScript,
    Unicode,
}

impl CaseMatching {
    pub(super) const fn of(ignore_case: bool, unicode: bool) -> Self {
        match (ignore_case, unicode) {
            (false, _) => Self::Exact,
            (true, false) => Self::JavaScript,
            (true, true) => Self::Unicode,
        }
    }

    /// Every character that matches another one, beside that one, in order.
    fn pairs(self) -> &'static [(char, char)] {
        static JAVASCRIPT: OnceLock<Vec<(char, char)>> = OnceLock::new();
        static UNICODE: OnceLock<Vec<(char, char)>> = OnceLock::new();
        match self {
            Self::Exact => &[],
            Self::JavaScript => JAVASCRIPT.get_or_init(pairs_of_javascript),
            Self::Unicode => UNICODE.get_or_init(pairs_of_unicode),
        }
    }

    /// Whether `a` matches `b`.
    pub(super) fn matches(self, a: char, b: char) -> bool {
        if a == b {
            return true;
        }
        if a.is_ascii() && b.is_ascii() {
            return self != Self::Exact && a.eq_ignore_ascii_case(&b);
        }
        self.pairs().binary_search(&(a, b)).is_ok()
    }

    /// The characters outside `low-high` that match one inside it: what a class holding the range
    /// matches beside it (`CharacterSetMatcher`).
    pub(super) fn others_of_range(self, low: char, high: char) -> impl Iterator<Item = char> {
        let pairs = self.pairs();
        let start = pairs.partition_point(|(c, _)| *c < low);
        let end = pairs.partition_point(|(c, _)| *c <= high);
        let inside = pairs.get(start..end).unwrap_or_default().iter();
        inside
            .map(|(_, other)| *other)
            .filter(move |other| !(low..=high).contains(other))
    }
}

/// `Canonicalize(rer, ch)` of an expression with the `i` flag and without `u`: the character
/// `toUpperCase` makes of `c`, when that is one code unit and not ASCII made of a character
/// outside it; `c` itself otherwise.
fn canonicalize(c: char) -> char {
    if u32::from(c) > LAST_ONE_UNIT_CHAR {
        return c;
    }
    let mut upper = c.to_uppercase();
    let (Some(upper_case), None) = (upper.next(), upper.next()) else {
        return c;
    };
    if u32::from(upper_case) > LAST_ONE_UNIT_CHAR || (!c.is_ascii() && upper_case.is_ascii()) {
        return c;
    }
    upper_case
}

fn pairs_of_javascript() -> Vec<(char, char)> {
    let mut by_canonical: HashMap<char, Vec<char>> = HashMap::new();
    for c in (0..=LAST_ONE_UNIT_CHAR).filter_map(char::from_u32) {
        by_canonical.entry(canonicalize(c)).or_default().push(c);
    }
    in_pairs(by_canonical.into_values())
}

fn pairs_of_unicode() -> Vec<(char, char)> {
    let cased = CodePointSetData::new::<ChangesWhenCasemapped>();
    let cased = cased.iter_ranges().flatten().filter_map(char::from_u32);
    in_pairs(cased.map(|c| {
        let mut cases = ClassUnicode::new([ClassUnicodeRange::new(c, c)]);
        // No error: `regex-syntax` is built with its table of cases.
        let _ = cases.try_case_fold_simple();
        let ranges = cases.iter().flat_map(|range| range.start()..=range.end());
        ranges.collect()
    }))
}

/// Each character of these groups beside every other one of its group.
fn in_pairs(groups: impl Iterator<Item = Vec<char>>) -> Vec<(char, char)> {
    let mut pairs = Vec::new();
    for group in groups {
        for c in &group {
            let others = group.iter().filter(|other| *other != c);
            pairs.extend(others.map(|other| (*c, *other)));
        }
    }
    pairs.sort_unstable();
    pairs.dedup();
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matches(a: char, b: char) -> bool {
        CaseMatching::JavaScript.matches(a, b)
    }

    fn others_of_range(low: char, high: char) -> Vec<char> {
        let mut others: Vec<char> = CaseMatching::JavaScript
            .others_of_range(low, high)
            .collect();
        others.sort_unstable();
        others
    }

    #[test]
    fn ascii_letters_match_their_other_case_only() {
        assert_eq!(others_of_range('k', 'k'), ['K']);
        assert_eq!(others_of_range('S', 'S'), ['s']);
        assert!(matches('k', 'K'));
        assert!(!matches('k', '\u{212A}'));
        assert!(!matches('K', '\u{212A}'));
        assert!(!matches('s', '\u{17F}'));
        assert!(!matches('S', '\u{17F}'));
        // The Kelvin sign and the long s match themselves.
        assert!(others_of_range('\u{212A}', '\u{212A}').is_empty());
        assert_eq!(canonicalize('\u{17F}'), '\u{17F}');
    }

    #[test]
    fn letters_outside_ascii_match_as_to_upper_case_says() {
        assert!(matches('é', 'É'));
        assert!(matches('σ', 'ς'));
        assert!(matches('Σ', 'ς'));
        assert!(matches('µ', 'Μ'));
        assert!(matches('ǅ', 'ǆ'));
        // Upper-cased to two characters, or no case of its own: only itself.
        assert!(!matches('ß', '\u{1E9E}'));
        assert!(!matches('ϴ', 'θ'));
        assert!(!matches('\u{2126}', 'ω'));
        assert!(!matches('ᾀ', 'ᾈ'));
        assert!(!matches('ı', 'I'));
        // Two UTF-16 code units: no case.
        assert!(!matches('\u{10400}', '\u{10428}'));
    }

    #[test]
    fn letters_match_as_unicode_folds_them_with_the_u_flag() {
        let unicode = CaseMatching::Unicode;
        for (a, b) in [
            ('k', '\u{212A}'),
            ('S', '\u{17F}'),
            ('ß', '\u{1E9E}'),
            ('ϴ', 'θ'),
            ('\u{2126}', 'ω'),
            ('ᾀ', 'ᾈ'),
            ('µ', 'Μ'),
            ('\u{10400}', '\u{10428}'),
        ] {
            assert!(unicode.matches(a, b) && unicode.matches(b, a), "{a} {b}");
            assert!(!CaseMatching::Exact.matches(a, b), "{a} {b}");
        }
        assert!(!unicode.matches('ı', 'I'));
        assert!(!unicode.matches('a', 'b'));
    }

    #[test]
    fn a_range_matches_the_other_case_of_what_it_holds() {
        // Neither the Kelvin sign nor the long s.
        assert_eq!(others_of_range('a', 'z'), ('A'..='Z').collect::<Vec<_>>());
        assert!(!others_of_range('\u{100}', '\u{17F}').contains(&'S'));
        assert_eq!(others_of_range('a', 'c'), ['A', 'B', 'C']);
        assert!(others_of_range('\u{212A}', '\u{212A}').is_empty());
        assert!(others_of_range('\u{0}', '\u{10FFFF}').is_empty());
    }
}
