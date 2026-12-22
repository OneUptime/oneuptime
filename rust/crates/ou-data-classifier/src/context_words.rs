//! The words around a value that say what it is (Node's `ContextWords.ts`).
//!
//! A detector names the lower-case words that, near a candidate, say what it is: "tel" before a
//! national phone number, "ssn" before nine digits in a row. The scanner looks for them around
//! each candidate, and the rules built on the detectors do too, for a type that is one only
//! beside its words: both read them here, so a finding and the rule that hides it never disagree
//! on what is a word.

use crate::js::{JsStr, JsString};

fn is_word_character(unit: Option<u16>) -> bool {
    unit.is_some_and(|unit| matches!(unit, 0x30..=0x39 | 0x41..=0x5a | 0x61..=0x7a))
}

/// Whether `word` appears in `text` as a word: not inside a longer one, so "pan" is found in
/// "card pan:" and not in "company". Both are lower case.
pub fn contains_word(text: JsStr<'_>, word: JsStr<'_>) -> bool {
    let starts_with_letter = is_word_character(word.at(0));
    let ends_with_letter = is_word_character(word.last());
    let mut from = 0;
    while let Some(found) = text.slice_from(from).index_of_js(word) {
        let start = from + found;
        let before = start.checked_sub(1).and_then(|before| text.at(before));
        let after = text.at(start + word.len());
        if !(starts_with_letter && is_word_character(before))
            && !(ends_with_letter && is_word_character(after))
        {
            return true;
        }
        from = start + 1;
    }
    false
}

/// Whether one of `words` is a word of the text from `before` characters before `[start, end)`
/// to `after` characters after it. The text is lower case.
pub fn any_word_near(
    lower_text: JsStr<'_>,
    start: usize,
    end: usize,
    words: &[JsString],
    before: usize,
    after: usize,
) -> bool {
    if words.is_empty() {
        return false;
    }
    let around = lower_text.slice(start.saturating_sub(before), end.saturating_add(after));
    words.iter().any(|word| contains_word(around, word.as_js()))
}

/// Whether a lower-case text holds one of `words` anywhere, in a word or not: what rules out a
/// whole text for a type that needs its words, before any candidate is looked for.
pub fn any_word_in(lower_text: JsStr<'_>, words: &[JsString]) -> bool {
    words
        .iter()
        .any(|word| lower_text.index_of_js(word.as_js()).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn holds(text: &str, word: &str) -> bool {
        contains_word(JsString::from(text).as_js(), JsString::from(word).as_js())
    }

    #[test]
    fn a_word_is_no_part_of_a_longer_one() {
        assert!(holds("card pan:", "pan") && holds("pan", "pan"));
        assert!(!holds("company", "pan") && !holds("pan2", "pan") && !holds("", "pan"));
        // The first is inside a word, the second is one.
        assert!(holds("company pan", "pan"));
        // A word that starts or ends with a mark stands beside a letter.
        assert!(holds("to:y", "to:") && !holds("xto:y", "to:"));
        assert!(holds("account #12", "account #"));
        assert!(holds("номер инн 7", "инн") && holds("инны", "инн"));
    }

    #[test]
    fn a_word_is_looked_for_as_far_as_it_is_told() {
        let text = JsString::from("ssn: 536221234 and tel");
        let words = [JsString::from("ssn"), JsString::from("tel")];
        assert!(any_word_near(text.as_js(), 5, 14, &words[..1], 5, 0));
        assert!(!any_word_near(text.as_js(), 5, 14, &words[..1], 4, 0));
        assert!(any_word_near(text.as_js(), 5, 14, &words[1..], 0, 8));
        assert!(!any_word_near(text.as_js(), 5, 14, &[], 99, 99));
        assert!(any_word_in(text.as_js(), &words) && !any_word_in(JsStr::default(), &words));
    }
}
