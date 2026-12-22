//! What JavaScript's `i` flag matches without the `u` flag: ECMA-262's `Canonicalize`, which
//! upper-cases a character to one character, and never turns one outside ASCII into one inside
//! it. Two characters match when they canonicalize to the same one.
//!
//! Unicode's simple case folding, which `regex-syntax`'s `(?i)` uses and the `u` flag asks for,
//! also matches `k` to the Kelvin sign (U+212A), `s` to the long s (U+017F), `ß` to `ẞ`
//! (U+1E9E), `θ` to `ϴ` (U+03F4), `ω` to the ohm sign (U+2126) and `å` to the angstrom sign
//! (U+212B). JavaScript without the `u` flag matches none of them. Such an expression reads
//! UTF-16 code units, and a character outside the Basic Multilingual Plane is two of them with
//! no case: it matches only itself.

use std::collections::HashMap;
use std::sync::OnceLock;

/// The last character of the Basic Multilingual Plane: one UTF-16 code unit.
const LAST_ONE_UNIT_CHAR: u32 = 0xFFFF;

/// `Canonicalize(rer, ch)` of an expression with the `i` flag and without `u`: the character
/// `toUpperCase` makes of `c`, when that is one code unit and not ASCII made of a character
/// outside it; `c` itself otherwise.
pub fn canonicalize(c: char) -> char {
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

/// Every character that canonicalizes as another one does, by what it canonicalizes to, and
/// those characters in order.
struct CaseClasses {
    by_canonical: HashMap<char, Vec<char>>,
    cased: Vec<char>,
}

fn case_classes() -> &'static CaseClasses {
    static CLASSES: OnceLock<CaseClasses> = OnceLock::new();
    CLASSES.get_or_init(|| {
        let mut by_canonical: HashMap<char, Vec<char>> = HashMap::new();
        for c in (0..=LAST_ONE_UNIT_CHAR).filter_map(char::from_u32) {
            by_canonical.entry(canonicalize(c)).or_default().push(c);
        }
        by_canonical.retain(|_, members| members.len() > 1);
        let mut cased: Vec<char> = by_canonical.values().flatten().copied().collect();
        cased.sort_unstable();
        CaseClasses {
            by_canonical,
            cased,
        }
    })
}

/// The characters `c` matches with the `i` flag and without `u`, `c` among them, in order; empty
/// when it matches only itself.
pub fn equivalents(c: char) -> &'static [char] {
    case_classes()
        .by_canonical
        .get(&canonicalize(c))
        .map_or(&[], Vec::as_slice)
}

/// Whether `a` matches `b` with the `i` flag and without `u`.
pub fn matches(a: char, b: char) -> bool {
    a == b || canonicalize(a) == canonicalize(b)
}

/// Whether `c` matches the class range `low-high` with the `i` flag and without `u`: whether a
/// character of the range canonicalizes as `c` does (`CharacterSetMatcher`).
pub fn in_range(c: char, low: char, high: char) -> bool {
    (low..=high).contains(&c)
        || equivalents(c)
            .iter()
            .any(|member| (low..=high).contains(member))
}

/// The characters outside `low-high` that match one inside it with the `i` flag and without
/// `u`, in order: what a class holding the range matches beside it.
pub fn others_of_range(low: char, high: char) -> Vec<char> {
    let cased = &case_classes().cased;
    let start = cased.partition_point(|c| *c < low);
    let end = cased.partition_point(|c| *c <= high);
    let mut others: Vec<char> = cased
        .get(start..end)
        .unwrap_or_default()
        .iter()
        .flat_map(|c| equivalents(*c).iter().copied())
        .filter(|member| !(low..=high).contains(member))
        .collect();
    others.sort_unstable();
    others.dedup();
    others
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_letters_match_their_other_case_only() {
        assert_eq!(equivalents('k'), &['K', 'k']);
        assert_eq!(equivalents('S'), &['S', 's']);
        assert!(matches('k', 'K'));
        assert!(!matches('k', '\u{212A}'));
        assert!(!matches('K', '\u{212A}'));
        assert!(!matches('s', '\u{17F}'));
        assert!(!matches('S', '\u{17F}'));
        // The Kelvin sign and the long s match themselves.
        assert_eq!(equivalents('\u{212A}'), &[] as &[char]);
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
    fn a_range_matches_the_other_case_of_what_it_holds() {
        assert!(in_range('Q', 'a', 'z'));
        assert!(!in_range('\u{212A}', 'a', 'z'));
        assert!(!in_range('\u{17F}', 'a', 'z'));
        assert!(!in_range('S', '\u{100}', '\u{17F}'));
        assert_eq!(others_of_range('a', 'c'), vec!['A', 'B', 'C']);
        assert_eq!(others_of_range('\u{212A}', '\u{212A}'), Vec::<char>::new());
        assert!(others_of_range('\u{0}', '\u{10FFFF}').is_empty());
    }
}
