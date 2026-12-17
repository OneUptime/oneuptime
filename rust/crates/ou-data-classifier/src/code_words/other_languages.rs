//! The words code writes its log lines with, in the languages most used after English (Node's
//! `CodeWordsOfOtherLanguages.ts`, #11339).
//!
//! The words of German, French, Spanish, Portuguese, Italian, Dutch and Japanese log lines: each
//! language's small words, what code does - most often as the participle a line reports it with -
//! and acts on, and how things are. They are read as English's are ([`super`]):
//!
//! - with the endings each language inflects a word with - a plural, the gender and number of a
//!   participle ("refusée", "rechazadas", "gelöschten") - down to a word of four letters at least,
//!   and never a small word's ("seit" makes no "Seiter");
//! - as code writes them: in lower case, in capitals, capitalized where a sentence starts - and a
//!   German noun capitalized anywhere, as German writes every noun, and two German nouns made one
//!   ("Zahlungsdienst"), each of five letters at least;
//! - as an identifier's or a hyphenated word's parts ("E-Mail-Adresse", "l'utilisateur");
//! - a word that is also a person's name only in lower case;
//! - Japanese, which runs its words together, by the words it is made of ([`read_japanese`]): its
//!   text parted into the vocabulary's words, longest first, and what is none of them - a name, a
//!   username - masked. A particle of one kana is kept only beside a word of the code's: a name is
//!   made of such kana as often as not ("もも", "はな").

use super::words_of_other_languages::*;
use super::{is_listed, length_of, words_of, Words};
use crate::regexp::unicode::is_of_japanese_script;
use std::collections::HashMap;
use std::sync::LazyLock;

/// A language whose words are read beside English's and Japanese's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CodeWordLanguage {
    /// German.
    German,
    /// French.
    French,
    /// Spanish.
    Spanish,
    /// Portuguese.
    Portuguese,
    /// Italian.
    Italian,
    /// Dutch.
    Dutch,
}

impl CodeWordLanguage {
    /// Every one of them.
    pub const ALL: [Self; 6] = [
        Self::German,
        Self::French,
        Self::Spanish,
        Self::Portuguese,
        Self::Italian,
        Self::Dutch,
    ];

    fn words(self) -> &'static LanguageWords {
        match self {
            Self::German => &GERMAN,
            Self::French => &FRENCH,
            Self::Spanish => &SPANISH,
            Self::Portuguese => &PORTUGUESE,
            Self::Italian => &ITALIAN,
            Self::Dutch => &DUTCH,
        }
    }

    /// What the language inflects a word with: each ending, and what the word has in its place.
    fn endings(self) -> &'static [(&'static str, &'static str)] {
        match self {
            // Of a participle or an adjective (-e, -en, -er, -es, -em), a plural (-e, -en, -n, -s,
            // -nen), a genitive (-s, -es).
            Self::German => &[
                ("e", ""),
                ("en", ""),
                ("er", ""),
                ("es", ""),
                ("em", ""),
                ("n", ""),
                ("s", ""),
                ("nen", ""),
            ],
            // refusée, refusés, refusées; commandes, nouveaux, invalides.
            Self::French => &[
                ("ée", "é"),
                ("és", "é"),
                ("ées", "é"),
                ("s", ""),
                ("x", ""),
                ("e", ""),
                ("es", ""),
            ],
            // rechazada, rechazados, rechazadas; usuarios, errores; reintentando, deteniendo;
            // rechazó, recibió.
            Self::Spanish => &[
                ("a", "o"),
                ("os", "o"),
                ("as", "o"),
                ("s", ""),
                ("es", ""),
                ("ando", "ar"),
                ("iendo", "er"),
                ("iendo", "ir"),
                ("ó", "ar"),
                ("ió", "er"),
                ("ió", "ir"),
            ],
            // recusada, recusados, recusadas; pedidos; conexões, credenciais, disponíveis;
            // tentando, recebendo, abrindo; recusou.
            Self::Portuguese => &[
                ("a", "o"),
                ("os", "o"),
                ("as", "o"),
                ("s", ""),
                ("es", ""),
                ("ões", "ão"),
                ("ais", "al"),
                ("eis", "el"),
                ("íveis", "ível"),
                ("ando", "ar"),
                ("endo", "er"),
                ("indo", "ir"),
                ("ou", "ar"),
            ],
            // rifiutata, rifiutati, rifiutate; utenti; fatture; elaborando; connettersi.
            Self::Italian => &[
                ("a", "o"),
                ("i", "o"),
                ("e", "o"),
                ("i", "e"),
                ("e", "a"),
                ("ando", "are"),
                ("endo", "ere"),
                ("endo", "ire"),
                ("rsi", "re"),
            ],
            // verwijderde; bestellingen, gebruikers, seconden.
            Self::Dutch => &[("e", ""), ("en", ""), ("n", ""), ("s", "")],
        }
    }
}

struct LanguageWords {
    small: Words,
    /// Read with the language's endings.
    content: Words,
}

fn language_words(small: &[&'static str], content: &[&[&'static str]]) -> LanguageWords {
    LanguageWords {
        small: words_of(&[small]),
        content: words_of(content),
    }
}

static GERMAN: LazyLock<LanguageWords> = LazyLock::new(|| {
    language_words(
        GERMAN_SMALL,
        &[GERMAN_CONTENT, GERMAN_NOUNS, GERMAN_LOANWORDS],
    )
});
static FRENCH: LazyLock<LanguageWords> =
    LazyLock::new(|| language_words(FRENCH_SMALL, &[FRENCH_CONTENT]));
static SPANISH: LazyLock<LanguageWords> =
    LazyLock::new(|| language_words(SPANISH_SMALL, &[SPANISH_CONTENT]));
static PORTUGUESE: LazyLock<LanguageWords> =
    LazyLock::new(|| language_words(PORTUGUESE_SMALL, &[PORTUGUESE_CONTENT]));
static ITALIAN: LazyLock<LanguageWords> =
    LazyLock::new(|| language_words(ITALIAN_SMALL, &[ITALIAN_CONTENT]));
static DUTCH: LazyLock<LanguageWords> =
    LazyLock::new(|| language_words(DUTCH_SMALL, &[DUTCH_CONTENT]));

static GERMAN_NOUN_WORDS: LazyLock<Words> =
    LazyLock::new(|| words_of(&[GERMAN_NOUNS, GERMAN_LOANWORDS]));

/// German's formal "you", capitalized wherever it stands: "Versuchen Sie es erneut", "Ihre
/// Bestellung".
const GERMAN_FORMAL_PRONOUNS: &[&str] = &["sie ihnen ihr ihre ihren ihrem ihrer ihres"];

/// The shortest base an ending is taken off down to: "neue" is listed, never "neu" and "e".
const MIN_BASE_LENGTH: usize = 4;

/// The shortest part of a German noun made of two.
const MIN_COMPOUND_PART_LENGTH: usize = 5;

/// The longest word read as another language's, in UTF-16 code units: none of theirs, nor two German
/// nouns made one, is longer.
pub const MAX_WORD_LENGTH_OF_OTHER_LANGUAGES: usize = 64;

/// The base forms a lower-case word of a language could be an inflection of.
pub fn inflections_in(language: CodeWordLanguage, lower: &str) -> Vec<String> {
    language
        .endings()
        .iter()
        .filter_map(|(ending, replacement)| {
            Some(format!("{}{replacement}", lower.strip_suffix(ending)?))
        })
        .filter(|base| length_of(base) >= MIN_BASE_LENGTH)
        .collect()
}

/// Whether a lower-case word is a word of a language's vocabulary: a small word as written, a
/// content word inflected too.
pub fn is_word_of_language(language: CodeWordLanguage, lower: &str) -> bool {
    let words = language.words();
    words.small.contains(lower)
        || words.content.contains(lower)
        || inflections_in(language, lower)
            .iter()
            .any(|base| words.content.contains(base.as_str()))
}

/// Whether a lower-case German word is a noun of the vocabulary's, as written or inflected.
fn is_german_noun_as_written(lower: &str) -> bool {
    GERMAN_NOUN_WORDS.contains(lower)
        || inflections_in(CodeWordLanguage::German, lower)
            .iter()
            .any(|base| GERMAN_NOUN_WORDS.contains(base.as_str()))
}

/// Whether a lower-case German word is two of the vocabulary's nouns made one, as German writes a
/// compound - "zahlungsdienst", "benutzerkonten" - each of five letters at least, an "s" between
/// them or none.
fn is_german_compound(lower: &str) -> bool {
    let places: Vec<usize> = lower.char_indices().map(|(at, _)| at).collect();
    let last = places.len().saturating_sub(MIN_COMPOUND_PART_LENGTH);
    (MIN_COMPOUND_PART_LENGTH..=last).any(|letters| {
        let Some((head, tail)) = places.get(letters).map(|at| lower.split_at(*at)) else {
            return false;
        };
        let has_known_head = || {
            GERMAN_NOUN_WORDS.contains(head)
                || head.strip_suffix('s').is_some_and(|head| {
                    letters > MIN_COMPOUND_PART_LENGTH && GERMAN_NOUN_WORDS.contains(head)
                })
        };
        has_known_head() && is_german_noun_as_written(tail)
    })
}

/// Whether German writes a lower-case word of its vocabulary capitalized wherever it stands: a noun
/// (one of the vocabulary's, inflected, or two of them made one) or its formal "you" ("Sie",
/// "Ihre").
pub fn is_capitalized_anywhere_in_german(lower: &str) -> bool {
    length_of(lower) <= MAX_WORD_LENGTH_OF_OTHER_LANGUAGES
        && (is_listed(GERMAN_FORMAL_PRONOUNS, lower)
            || is_german_noun_as_written(lower)
            || is_german_compound(lower))
}

/// Whether a lower-case word is a word of any of these languages' vocabularies.
pub fn is_word_of_other_language(lower: &str) -> bool {
    length_of(lower) <= MAX_WORD_LENGTH_OF_OTHER_LANGUAGES
        && (CodeWordLanguage::ALL
            .into_iter()
            .any(|language| is_word_of_language(language, lower))
            || is_german_compound(lower))
}

/// Whether a lower-case word is a name these vocabularies keep only in lower case.
pub fn is_name_like_in_other_language(lower: &str) -> bool {
    is_listed(NAME_LIKE_WORDS_OF_OTHER_LANGUAGES, lower)
}

static JAPANESE_WORD_SET: LazyLock<Words> = LazyLock::new(|| words_of(&[JAPANESE_WORDS]));

/// The lengths, in characters, of the words that start with each character, longest first: where no
/// word starts, nothing is looked up.
static WORD_LENGTHS_BY_FIRST_CHARACTER: LazyLock<HashMap<char, Vec<usize>>> = LazyLock::new(|| {
    let mut lengths: HashMap<char, Vec<usize>> = HashMap::new();
    for word in JAPANESE_WORD_SET.iter() {
        if let Some(first) = word.chars().next() {
            lengths.entry(first).or_default().push(word.chars().count());
        }
    }
    for of_first in lengths.values_mut() {
        of_first.sort_unstable_by(|a, b| b.cmp(a));
        of_first.dedup();
    }
    lengths
});

/// Whether a text holds a character of the scripts Japanese is written in.
pub fn holds_japanese(text: &str) -> bool {
    text.chars()
        .any(|character| is_of_japanese_script(u32::from(character)))
}

/// What a part of a Japanese text is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JapanesePartKind {
    /// A word of the vocabulary of two characters or more.
    Word,
    /// A particle of the vocabulary, of one kana.
    Particle,
    /// Characters of Japanese's scripts no word of the vocabulary is.
    Unknown,
    /// A run of another script's characters - a username, an identifier - for the caller to judge.
    Other,
}

/// A part of a Japanese text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JapanesePart<'a> {
    /// The part.
    pub text: &'a str,
    /// What it is.
    pub kind: JapanesePartKind,
}

/// A text of the scripts Japanese is written in - with what else a word runs into there, a
/// username's letters, digits - parted into the words of the vocabulary, the longest one at each
/// place first, the runs of what is none of them, and the runs of another script:
/// "田中さんの注文が失敗しました" is 田中さん, の, 注文, が, 失敗, しました. In time in line with the
/// text's length times the number of words that start with one character.
///
/// Node reads a text by its UTF-16 code units, and one that holds a Han character beyond U+FFFF -
/// the 𠮷 of a family name - never ends there; here such a character is a character of Japanese's no
/// word of the vocabulary is.
pub fn read_japanese(text: &str) -> Vec<JapanesePart<'_>> {
    let characters: Vec<(usize, char)> = text.char_indices().collect();
    let place = |index: usize| characters.get(index).map_or(text.len(), |(at, _)| *at);
    let slice = |from: usize, to: usize| text.get(place(from)..place(to)).unwrap_or_default();
    let mut parts: Vec<JapanesePart<'_>> = Vec::new();
    let mut unknown_from: Option<usize> = None;
    let mut at = 0;
    while let Some(&(_, character)) = characters.get(at) {
        let (length, kind) = if is_of_japanese_script(u32::from(character)) {
            let word = WORD_LENGTHS_BY_FIRST_CHARACTER
                .get(&character)
                .into_iter()
                .flatten()
                .find(|length| JAPANESE_WORD_SET.contains(slice(at, at + **length)));
            if let Some(length) = word {
                (*length, JapanesePartKind::Word)
            } else if is_listed(JAPANESE_PARTICLES, slice(at, at + 1)) {
                (1, JapanesePartKind::Particle)
            } else {
                unknown_from = unknown_from.or(Some(at));
                at += 1;
                continue;
            }
        } else {
            let run = characters
                .iter()
                .skip(at)
                .take_while(|(_, other)| !is_of_japanese_script(u32::from(*other)))
                .count();
            (run, JapanesePartKind::Other)
        };
        if let Some(from) = unknown_from.take() {
            parts.push(JapanesePart {
                text: slice(from, at),
                kind: JapanesePartKind::Unknown,
            });
        }
        parts.push(JapanesePart {
            text: slice(at, at + length),
            kind,
        });
        at += length;
    }
    if let Some(from) = unknown_from {
        parts.push(JapanesePart {
            text: slice(from, at),
            kind: JapanesePartKind::Unknown,
        });
    }
    parts
}

/// Which parts of a Japanese text are the code's: its words, a run of another script
/// `is_kept_elsewhere` keeps, and a particle beside either of those - never a particle among what is
/// none of them, nor one beside another: names are made of such kana as often as not ("もも",
/// "はな", "とも"), and the particles that go together are words of the vocabulary ("には", "での").
pub fn kept_japanese_parts(
    parts: &[JapanesePart<'_>],
    is_kept_elsewhere: impl Fn(&str) -> bool,
) -> Vec<bool> {
    let is_word_kept: Vec<bool> = parts
        .iter()
        .map(|part| match part.kind {
            JapanesePartKind::Word => true,
            JapanesePartKind::Other => is_kept_elsewhere(part.text),
            JapanesePartKind::Particle | JapanesePartKind::Unknown => false,
        })
        .collect();
    parts
        .iter()
        .enumerate()
        .map(|(index, part)| {
            if part.kind != JapanesePartKind::Particle {
                return is_word_kept.get(index).copied().unwrap_or(false);
            }
            let beside = [index.checked_sub(1), Some(index + 1)];
            let is_beside_a_particle = beside
                .iter()
                .flatten()
                .filter_map(|beside| parts.get(*beside))
                .any(|part| part.kind == JapanesePartKind::Particle);
            !is_beside_a_particle
                && beside
                    .iter()
                    .flatten()
                    .any(|beside| is_word_kept.get(*beside).copied().unwrap_or(false))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_is_read_with_its_languages_endings() {
        for (language, word) in [
            (CodeWordLanguage::German, "gelöschten"),
            (CodeWordLanguage::French, "refusées"),
            (CodeWordLanguage::Spanish, "rechazadas"),
            (CodeWordLanguage::Portuguese, "conexões"),
            (CodeWordLanguage::Italian, "rifiutate"),
            (CodeWordLanguage::Dutch, "verwijderde"),
        ] {
            assert!(is_word_of_language(language, word), "{word}");
            assert!(is_word_of_other_language(word), "{word}");
        }
        assert!(!is_word_of_language(CodeWordLanguage::German, "seiter"));
        assert!(!is_word_of_other_language(&"zahlung".repeat(10)));
    }

    #[test]
    fn german_makes_one_noun_of_two() {
        for word in ["zahlungsdienst", "benutzerkonten", "zahlung", "ihre"] {
            assert!(is_capitalized_anywhere_in_german(word), "{word}");
        }
        for word in ["abgelehnt", "zahlungsmüller", "dienst-"] {
            assert!(!is_capitalized_anywhere_in_german(word), "{word}");
        }
    }

    #[test]
    fn a_particle_is_kept_only_beside_a_word() {
        let kept = |text: &str| kept_japanese_parts(&read_japanese(text), |_| false);
        assert_eq!(kept("もも"), [false, false]);
        assert_eq!(kept("注文は"), [true, true]);
        assert_eq!(kept("jdoeの注文"), [false, true, true]);
    }
}
