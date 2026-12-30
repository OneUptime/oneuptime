//! The words code writes its log lines with (Node's `CodeWords.ts`, #11098, #11204).
//!
//! A telemetry leak's place carries the text its records hold - a log line, an exception's message,
//! a span's name - as a template, every value a detector finds replaced by its type's name. A word
//! no detector names - a person's name, a username - is told from the code's own words by no
//! record: the words two records of one line share need not be the code's.
//!
//! So a template keeps a word only when it is one code writes log lines with: a word of this
//! vocabulary - English's own small words, the verbs and nouns log lines, messages and span names
//! are made of, and technology's names - read with its inflections ("declined", "retries",
//! "handler") and as the parts of an identifier ("PaymentService", "user_id", "order.created").
//! Every other word is masked, however many records share it. It is no list of names to take out,
//! which could never be whole: a word is kept for being known, never for being unknown.
//!
//! A person's name is written capitalized. So a capitalized word in the middle of a sentence ("for
//! Grace Brown") is kept only when it names a technology (Stripe, Redis, PostgreSQL). And the
//! vocabulary's words that are also people's names ("will", "page", "price") are kept only in lower
//! case, or as part of an identifier with a word that is not.
//!
//! A line written in German, French, Spanish, Portuguese, Italian, Dutch or Japanese keeps the
//! code's words of it too (#11339, [`other_languages`]): read as English's are - and Japanese,
//! which runs its words together, by the words it is made of ([`japanese_word_parts`]).
//!
//! Each question is a lookup, a few suffixes taken off, and an identifier split once: in time in
//! line with the word's length.

mod english_words;
pub mod other_languages;
mod words_of_other_languages;

use crate::regexp::unicode::{is_latin, is_letter, is_mark, is_number};
use other_languages::{
    holds_japanese, is_capitalized_anywhere_in_german, is_name_like_in_other_language,
    is_word_of_other_language, kept_japanese_parts, read_japanese,
    MAX_WORD_LENGTH_OF_OTHER_LANGUAGES,
};
use std::collections::HashSet;
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

type Words = HashSet<&'static str>;

/// The words of lists of words a space apart.
fn words_of(lists: &[&[&'static str]]) -> Words {
    lists
        .iter()
        .flat_map(|list| list.iter())
        .flat_map(|line| line.split(' '))
        .collect()
}

/// How long a word is as JavaScript counts it, in UTF-16 code units.
fn length_of(word: &str) -> usize {
    word.encode_utf16().count()
}

static VOCABULARY: LazyLock<Words> = LazyLock::new(|| {
    use english_words::*;
    words_of(&[
        FUNCTION_WORDS,
        ACTIONS,
        THINGS,
        STATES,
        MEASURES,
        SOFTWARE_WORDS,
        TECHNOLOGY,
        PRODUCTS,
    ])
});

/// The words read inflected: what code does and acts on, and how things are - never English's small
/// words ("Anders" is no "and"), and a technology's word only of four letters or more ("Nils" is no
/// "nil").
static INFLECTED_WORDS: LazyLock<Words> = LazyLock::new(|| {
    use english_words::*;
    let mut words = words_of(&[ACTIONS, THINGS, STATES, MEASURES, SOFTWARE_WORDS]);
    words.extend(
        words_of(&[TECHNOLOGY, PRODUCTS])
            .into_iter()
            .filter(|word| word.len() >= 4),
    );
    words
});

/// The names of technology: kept capitalized anywhere.
static TECHNOLOGY_NAMES: LazyLock<Words> = LazyLock::new(|| words_of(&[english_words::PRODUCTS]));

static NAME_LIKE_WORDS: LazyLock<Words> =
    LazyLock::new(|| words_of(&[english_words::NAME_LIKE_WORDS]));

/// The shortest word a prefix is read before.
const MIN_PREFIXED_LENGTH: usize = 4;

/// The shortest stem an ending is taken off down to: "used" is "use", "red" no "r".
const MIN_STEM_LENGTH: usize = 3;

fn is_listed(list: &[&str], word: &str) -> bool {
    list.iter()
        .any(|line| line.split(' ').any(|known| known == word))
}

/// The base forms a lower-case word could be an inflection of: "retries" of "retry", "declined" of
/// "decline", "stopped" of "stop", "handlers" of "handle", "successfully" of "successful". Each only
/// when what is left is long enough to be a word.
pub fn inflections_of(lower: &str) -> Vec<String> {
    let mut stems: Vec<String> = Vec::new();
    let mut add = |stem: &str, ending: &str| {
        if length_of(stem) + ending.len() >= MIN_STEM_LENGTH {
            stems.push(format!("{stem}{ending}"));
        }
    };
    // stopp -> stop, committ -> commit.
    let undoubled = |stem: &str| -> Option<String> {
        let mut letters = stem.chars().rev();
        let is_doubled = letters
            .next()
            .is_some_and(|last| letters.next() == Some(last));
        let mut undoubled = stem.to_string();
        undoubled.pop();
        (is_doubled && length_of(stem) > MIN_STEM_LENGTH).then_some(undoubled)
    };
    if let Some(stem) = lower.strip_suffix("ies") {
        add(stem, "y");
    }
    if let Some(stem) = lower.strip_suffix("es") {
        add(stem, "");
    }
    if let Some(stem) = lower.strip_suffix('s').filter(|stem| !stem.ends_with('s')) {
        add(stem, "");
    }
    if let Some(stem) = lower.strip_suffix("ied") {
        add(stem, "y");
    }
    if let Some(stem) = lower.strip_suffix("ed") {
        add(stem, "");
        add(stem, "e");
        if let Some(stem) = undoubled(stem) {
            add(&stem, "");
        }
    }
    if let Some(stem) = lower.strip_suffix("ing") {
        add(stem, "");
        add(stem, "e");
        if let Some(stem) = undoubled(stem) {
            add(&stem, "");
        }
    }
    if let Some(stem) = lower.strip_suffix("ers").or(lower.strip_suffix("er")) {
        add(stem, "");
        add(stem, "e");
        if let Some(stem) = undoubled(stem) {
            add(&stem, "");
        }
    }
    if let Some(stem) = lower.strip_suffix("ly") {
        add(stem, "");
    }
    stems
}

/// Whether a lower-case word is a word code acts with or on, as written or inflected.
fn is_inflected_content_word(lower: &str) -> bool {
    INFLECTED_WORDS.contains(lower)
        || inflections_of(lower)
            .iter()
            .any(|stem| INFLECTED_WORDS.contains(stem.as_str()))
}

/// Whether a lower-case word is the vocabulary's: as written, inflected, or a word code acts with or
/// on under one of the prefixes a word is read under ("unmatched", "resend").
pub fn is_vocabulary_word(lower: &str) -> bool {
    if is_listed(english_words::NEVER_KEPT, lower) {
        return false;
    }
    if VOCABULARY.contains(lower) || is_inflected_content_word(lower) {
        return true;
    }
    english_words::PREFIXES
        .iter()
        .flat_map(|line| line.split(' '))
        .filter_map(|prefix| lower.strip_prefix(prefix))
        .any(|rest| length_of(rest) >= MIN_PREFIXED_LENGTH && is_inflected_content_word(rest))
}

/// Whether a lower-case word is a person's name the vocabulary would keep: one of its words that is
/// also a name, or the -s or -er form of one ("Wills", "Parker").
pub fn is_name_like(lower: &str) -> bool {
    if NAME_LIKE_WORDS.contains(lower) {
        return true;
    }
    if VOCABULARY.contains(lower) {
        return false;
    }
    let without_s = lower.strip_suffix('s').filter(|stem| !stem.ends_with('s'));
    let without_er = lower.strip_suffix("er");
    let without_r = without_er.and(lower.strip_suffix('r'));
    [without_s, without_er, without_r]
        .into_iter()
        .flatten()
        .any(|stem| NAME_LIKE_WORDS.contains(stem))
}

/// How a word is written: what tells a name from code's words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Casing {
    Lower,
    Upper,
    /// Its first letter alone: "Payment", "Grace".
    Capitalized,
    /// Anything else: "GitHub", "iOS", "McDonald".
    Mixed,
}

/// How a word is written, by its ASCII letters.
fn casing_of(part: &str) -> Casing {
    let letters = part.bytes().filter(u8::is_ascii_alphabetic).count();
    let uppers = part.bytes().filter(u8::is_ascii_uppercase).count();
    if uppers == 0 {
        Casing::Lower
    } else if uppers == letters {
        Casing::Upper
    } else if uppers == 1 && part.starts_with(|first: char| first.is_ascii_uppercase()) {
        Casing::Capitalized
    } else {
        Casing::Mixed
    }
}

/// A word's runs of letters, split where its case turns as well: before an upper-case letter after
/// one that is not, or before one the next is lower case after (`XMLHttp`'s "H").
fn letter_runs(
    word: &str,
    is_letter: impl Fn(char) -> bool,
    is_upper: impl Fn(char) -> bool,
    is_lower: impl Fn(char) -> bool,
) -> Vec<&str> {
    let characters: Vec<(usize, char)> = word.char_indices().collect();
    let mut runs: Vec<&str> = Vec::new();
    let mut start: Option<usize> = None;
    let mut end_at = |start: &mut Option<usize>, at: usize| {
        runs.extend(start.take().and_then(|from| word.get(from..at)));
    };
    for (index, &(at, character)) in characters.iter().enumerate() {
        if !is_letter(character) {
            end_at(&mut start, at);
            continue;
        }
        let turns = start.is_some()
            && is_upper(character)
            && (!index
                .checked_sub(1)
                .and_then(|before| characters.get(before))
                .is_some_and(|(_, before)| is_upper(*before))
                || characters
                    .get(index + 1)
                    .is_some_and(|(_, next)| is_lower(*next)));
        if turns {
            end_at(&mut start, at);
        }
        start = start.or(Some(at));
    }
    end_at(&mut start, word.len());
    runs
}

/// A word's letters in the runs an identifier is written in: at its separators (_ - . : / '),
/// between letters and digits, and where its case turns ("processPayment", "XMLHttpRequest",
/// "user_id"). Digits are left out: a number is no word to judge.
pub fn identifier_parts(word: &str) -> Vec<&str> {
    letter_runs(
        word,
        |letter| letter.is_ascii_alphabetic(),
        |letter| letter.is_ascii_uppercase(),
        |letter| letter.is_ascii_lowercase(),
    )
}

/// Where a word stands.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WordPlace {
    /// The word starts a sentence: the text's first, or after a full stop, a colon, a closing
    /// bracket, an "=" - where code capitalizes its own words.
    pub at_sentence_start: bool,
}

/// Whether a word of the vocabulary is written as code writes it: in lower case; in capitals, or
/// capitalized where a sentence starts or inside an identifier, unless it is also a person's name;
/// or, a technology's name, however it is capitalized. `is_whole`: the word is all of what the
/// template holds there, not one part of an identifier.
fn is_written_as_code_writes_it(word: &str, lower: &str, place: WordPlace, is_whole: bool) -> bool {
    let casing = casing_of(word);
    if casing == Casing::Lower {
        return true;
    }
    if is_name_like(lower) {
        return casing == Casing::Upper && is_listed(english_words::NAME_LIKE_ACRONYMS, lower);
    }
    if TECHNOLOGY_NAMES.contains(lower) {
        return true;
    }
    match casing {
        Casing::Lower | Casing::Upper => true,
        Casing::Capitalized => place.at_sentence_start || !is_whole,
        Casing::Mixed => false,
    }
}

/// Whether a whole word, as a template holds it, is one code writes: every word of it the
/// vocabulary's, written as code writes it - never capitalized in the middle of a sentence unless it
/// names a technology. Of an identifier ("PaymentService", "user_id", "XMLHttpRequest"), each part
/// the vocabulary's, in any case, and one of them no person's name. A single letter is kept: it
/// names no one.
pub fn is_code_word(word: &str, place: WordPlace) -> bool {
    if word.is_empty() {
        return false;
    }
    if holds_japanese(word) {
        return japanese_word_parts(word).iter().all(|part| part.is_kept);
    }
    (word.is_ascii() && is_english_code_word(word, place))
        || is_code_word_of_other_language(word, place)
}

/// [`is_code_word`], of a word of ASCII letters, as English writes it.
fn is_english_code_word(word: &str, place: WordPlace) -> bool {
    let lower = word.to_ascii_lowercase();
    // A contraction, or a word written whole: "don't", "PostgreSQL", "signup". One whose case turns
    // inside it, and no technology's name ("userId"), is read as the identifier it is, below.
    if lower.len() > 1
        && VOCABULARY.contains(lower.as_str())
        && (casing_of(word) != Casing::Mixed || TECHNOLOGY_NAMES.contains(lower.as_str()))
    {
        return is_written_as_code_writes_it(word, &lower, place, true);
    }
    match identifier_parts(word).as_slice() {
        // Digits and separators alone: no word to judge.
        [] => true,
        [part] => {
            let lower = part.to_ascii_lowercase();
            part.len() == 1
                || (is_vocabulary_word(&lower)
                    && is_written_as_code_writes_it(part, &lower, place, part.len() == word.len()))
        }
        parts => is_code_identifier(parts, is_vocabulary_word, is_name_like),
    }
}

/// Whether an identifier is code's: every part a word of the vocabulary's, one of them no name -
/// "bill_price", "Grant-Page" are names, however they are joined.
fn is_code_identifier(
    parts: &[&str],
    is_known: impl Fn(&str) -> bool,
    is_name_like: impl Fn(&str) -> bool,
) -> bool {
    let words: Vec<String> = parts
        .iter()
        .filter(|part| part.chars().count() > 1)
        .map(|part| part.to_lowercase())
        .collect();
    words.iter().all(|word| is_known(word))
        && (words.is_empty() || words.iter().any(|word| !is_name_like(word)))
}

/// A part of a word, kept or not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WordPart {
    /// The part.
    pub text: String,
    /// Whether it is the code's.
    pub is_kept: bool,
}

/// A word of Japanese, which runs its words together, parted into the words it is made of, each kept
/// when it is one of the vocabulary's: a run of another script inside it (a username, an
/// identifier) by [`is_code_word`], and a particle only beside a word kept. What is kept of
/// "田中さんの注文が失敗しました" is の注文が失敗しました, and 田中さん is masked.
pub fn japanese_word_parts(word: &str) -> Vec<WordPart> {
    let parts = read_japanese(word);
    // No sentence starts inside a run of Japanese.
    let kept = kept_japanese_parts(&parts, |run| is_code_word(run, WordPlace::default()));
    parts
        .into_iter()
        .zip(kept)
        .map(|(part, is_kept)| WordPart {
            text: part.text.to_string(),
            is_kept,
        })
        .collect()
}

/// A character of a word of a Latin script: its letters, the marks on them, digits, and what an
/// identifier, a hyphenated or an elided word is joined with ("E-Mail-Adresse", "l'utilisateur",
/// "dell'ordine").
fn is_of_latin_word(character: char) -> bool {
    let code_point = u32::from(character);
    "'’._-/:".contains(character)
        || is_latin(code_point)
        || is_mark(code_point)
        || is_number(code_point)
}

/// Whether a character has a case and is written in capitals.
fn is_upper_letter(character: char) -> bool {
    !character.to_lowercase().eq([character]) && character.to_uppercase().eq([character])
}

/// Whether a character has a case and is written in lower case.
fn is_lower_letter(character: char) -> bool {
    !character.to_uppercase().eq([character]) && character.to_lowercase().eq([character])
}

/// How a word of any cased script is written.
fn casing_of_any_script(part: &str) -> Casing {
    if part == part.to_lowercase() {
        return Casing::Lower;
    }
    if part == part.to_uppercase() {
        return Casing::Upper;
    }
    let mut rest = part.chars();
    let is_first_upper = rest.next().is_some_and(is_upper_letter);
    if is_first_upper && rest.as_str() == rest.as_str().to_lowercase() {
        Casing::Capitalized
    } else {
        Casing::Mixed
    }
}

/// Whether a lower-case word is a name a vocabulary keeps in lower case alone: English's or another
/// language's.
fn is_name_like_in_any_language(lower: &str) -> bool {
    is_name_like(lower) || is_name_like_in_other_language(lower)
}

/// Whether a word of another language's vocabulary is written as code writes it: in lower case; in
/// capitals; capitalized where a sentence starts, inside an identifier, or - a German noun -
/// anywhere. Never, but in lower case, a word that is also a person's name.
fn is_written_as_code_writes_it_in_other_language(
    part: &str,
    lower: &str,
    place: WordPlace,
    is_whole: bool,
) -> bool {
    match casing_of_any_script(part) {
        Casing::Lower => true,
        _ if is_name_like_in_any_language(lower) => false,
        Casing::Upper => true,
        Casing::Capitalized => {
            place.at_sentence_start || !is_whole || is_capitalized_anywhere_in_german(lower)
        }
        Casing::Mixed => false,
    }
}

/// [`is_code_word`], of a word of another language's vocabulary: a word written whole, as code
/// writes it; or an identifier, a hyphenated or an elided word, every part of it a word of English's
/// vocabulary or another language's, in any case, and one of them no person's name.
fn is_code_word_of_other_language(word: &str, place: WordPlace) -> bool {
    if length_of(word) > MAX_WORD_LENGTH_OF_OTHER_LANGUAGES {
        return false;
    }
    let text: String = word.nfc().collect();
    if !text.chars().all(is_of_latin_word) {
        return false;
    }
    let parts = letter_runs(
        &text,
        // JavaScript reads a word by its code units, and one beyond U+FFFF is two that are no
        // letter.
        |letter| {
            let code_point = u32::from(letter);
            code_point <= 0xffff && (is_letter(code_point) || is_mark(code_point))
        },
        is_upper_letter,
        is_lower_letter,
    );
    match parts.as_slice() {
        // Digits and joiners alone: no word to judge.
        [] => true,
        [part] => {
            let lower = part.to_lowercase();
            part.chars().count() == 1
                || (is_word_of_other_language(&lower)
                    && is_written_as_code_writes_it_in_other_language(
                        part,
                        &lower,
                        place,
                        part.len() == text.len(),
                    ))
        }
        parts => is_code_identifier(
            parts,
            |lower| is_vocabulary_word(lower) || is_word_of_other_language(lower),
            is_name_like_in_any_language,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INSIDE: WordPlace = WordPlace {
        at_sentence_start: false,
    };
    const START: WordPlace = WordPlace {
        at_sentence_start: true,
    };

    #[test]
    fn a_word_is_kept_for_being_known() {
        for word in [
            "payment",
            "declined",
            "retries",
            "PaymentService",
            "user_id",
            "XMLHttpRequest",
            "don't",
            "Stripe",
            "PING",
            "will",
            "x",
            "42",
            "willRetry",
            "Zahlungsdienst",
            "refusée",
            "l'utilisateur",
        ] {
            assert!(is_code_word(word, INSIDE), "{word}");
        }
        for word in [
            "",
            "Payment",
            "jdoe",
            "Lovelace",
            "Will",
            "Page",
            "bill_price",
            "depressed",
            "Müller",
            "e\u{301}x9z",
        ] {
            assert!(!is_code_word(word, INSIDE), "{word}");
        }
        assert!(is_code_word("Payment", START) && !is_code_word("Grace", START));
    }

    #[test]
    fn japanese_is_parted_into_its_words() {
        let parts = |word: &str| -> Vec<(String, bool)> {
            japanese_word_parts(word)
                .into_iter()
                .map(|part| (part.text, part.is_kept))
                .collect()
        };
        let kept = |text: &str| (text.to_string(), true);
        let masked = |text: &str| (text.to_string(), false);
        assert_eq!(
            parts("田中さんの注文が失敗しました"),
            [
                masked("田中さん"),
                kept("の"),
                kept("注文"),
                kept("が"),
                kept("失敗"),
                kept("しました")
            ]
        );
        // A name written with a character beyond U+FFFF is a name.
        assert_eq!(
            parts("𠮷田の注文"),
            [masked("𠮷田"), kept("の"), kept("注文")]
        );
        assert!(!is_code_word("𠮷", START));
    }

    #[test]
    fn an_identifier_is_split_where_its_case_turns() {
        for (word, parts) in [
            ("XMLHttpRequest2_id", vec!["XML", "Http", "Request", "id"]),
            ("processPayment", vec!["process", "Payment"]),
            ("ÉtatID", vec!["tat", "ID"]),
            ("12-3", vec![]),
        ] {
            assert_eq!(identifier_parts(word), parts, "{word}");
        }
    }
}
