//! The words docs search forgives (Node's `FeatureSet/Docs/Utils/DocsSearchWords.ts`, issue
//! #6822), as the docs reader ([`super::ai_reader`]) reads them for Ask AI's and the MCP
//! server's `search_docs`, and the docs' search box ([`super::search`]):
//!
//! - a reader's word for what the docs call otherwise: "pager" finds the on-call pages,
//!   "outage" the incident pages, "2fa" two-factor authentication ([`docs_search_synonyms`]);
//! - one or two wrong letters: "escalaton" finds "escalation" ([`typo_allowance`],
//!   [`within_edit_distance`], [`DocsVocabulary::near`]);
//! - the start of a word: "kube" finds "kubernetes" ([`DocsVocabulary::starting_with`]);
//! - a word a question is phrased with, not about: "Wie überwache ich meine Website?" looks
//!   for "überwache" and "Website" ([`docs_search_question_words`]), and is a question by the
//!   words it asks with ([`is_docs_search_asking_word`]);
//! - a word's endings, per language: "nettstedet" is "nettsted", "сайта" is "сайт",
//!   "웹사이트를" is "웹사이트" ([`docs_word_endings`]);
//! - a compound the question's words make: "övervaka" and "webbplats" are
//!   "Webbplatsövervakning" ([`is_docs_search_compounding_language`]).
//!
//! The lists are in `search_words/data.rs`. Nothing here reads a file or a network.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use icu_properties::props::{GeneralCategory, GeneralCategoryGroup, Script};
use icu_properties::CodePointMapData;
use regex_automata::meta::Regex;
use unicode_normalization::UnicodeNormalization;

use super::is_js_space;

mod data;

// ============================================================================
// Letters, marks, numbers and scripts, as JavaScript's `\p{...}` reads them
// ============================================================================

/// Whether `c` is a letter, a mark or a number (`[\p{L}\p{M}\p{N}]`): what a word is made of.
pub(crate) fn is_word_char(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_alphanumeric();
    }
    let category = CodePointMapData::<GeneralCategory>::new().get(c);
    GeneralCategoryGroup::Letter.contains(category)
        || GeneralCategoryGroup::Mark.contains(category)
        || GeneralCategoryGroup::Number.contains(category)
}

/// Whether `c` is a mark (`\p{M}`).
pub(crate) fn is_mark(c: char) -> bool {
    !c.is_ascii()
        && GeneralCategoryGroup::Mark.contains(CodePointMapData::<GeneralCategory>::new().get(c))
}

/// Whether `c` is a number (`\p{N}`).
pub(crate) fn is_number(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_digit();
    }
    GeneralCategoryGroup::Number.contains(CodePointMapData::<GeneralCategory>::new().get(c))
}

fn script_of(c: char) -> Script {
    CodePointMapData::<Script>::new().get(c)
}

/// Whether `c` is written without spaces between words (`[\p{Script=Han}\p{Script=Hiragana}
/// \p{Script=Katakana}]`): Chinese and Japanese are read in pairs of characters.
pub(crate) fn is_unspaced_script_char(c: char) -> bool {
    !c.is_ascii()
        && matches!(
            script_of(c),
            Script::Han | Script::Hiragana | Script::Katakana
        )
}

/// Whether `text` holds a character of a script written without spaces (`UNSPACED_SCRIPT`).
pub(crate) fn has_unspaced_script(text: &str) -> bool {
    !text.is_ascii() && text.chars().any(is_unspaced_script_char)
}

/// The scripts a language's endings are taken off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WordScript {
    /// `^[\p{Script=Latin}\p{M}\p{N}]+$` (`LATIN_SCRIPT_WORD`).
    Latin,
    /// `^[\p{Script=Cyrillic}\p{M}\p{N}]+$`.
    Cyrillic,
    /// `^[\p{Script=Hangul}\p{N}]+$`: no marks.
    Hangul,
    /// `^[\p{Script=Arabic}\p{M}\p{N}]+$`.
    Arabic,
    /// `^[\p{Script=Devanagari}\p{M}\p{N}]+$`.
    Devanagari,
}

impl WordScript {
    /// Whether `word` is all of this script's letters, marks (but Hangul's) and numbers.
    pub(crate) fn writes(self, word: &str) -> bool {
        if word.is_empty() {
            return false;
        }
        if self == WordScript::Latin && word.is_ascii() {
            return word.bytes().all(|b| b.is_ascii_alphanumeric());
        }
        word.chars().all(|c| {
            if c.is_ascii() {
                return c.is_ascii_digit()
                    || (self == WordScript::Latin && c.is_ascii_alphabetic());
            }
            let script = script_of(c);
            let own = match self {
                WordScript::Latin => script == Script::Latin,
                WordScript::Cyrillic => script == Script::Cyrillic,
                WordScript::Hangul => script == Script::Hangul,
                WordScript::Arabic => script == Script::Arabic,
                WordScript::Devanagari => script == Script::Devanagari,
            };
            own || is_number(c) || (self != WordScript::Hangul && is_mark(c))
        })
    }
}

/// Whether `word` is a Latin-script word (`LATIN_SCRIPT_WORD`: letters, marks, numbers).
pub(crate) fn is_latin_script_word(word: &str) -> bool {
    WordScript::Latin.writes(word)
}

/// `text` without its marks, its letters taken apart first (`normalize("NFKD")` and
/// `replace(/\p{M}/gu, "")`): "caída" is "caida".
pub(crate) fn without_marks(text: &str) -> String {
    if text.is_ascii() {
        return text.to_string();
    }
    text.nfkd().filter(|c| !is_mark(*c)).collect()
}

/// `text` as `String.prototype.normalize("NFKC")` writes it.
pub(crate) fn nfkc(text: &str) -> String {
    if text.is_ascii()
        || unicode_normalization::is_nfkc_quick(text.chars())
            == unicode_normalization::IsNormalized::Yes
    {
        return text.to_string();
    }
    text.nfkc().collect()
}

/// `text` as JavaScript's `toLowerCase` writes it.
pub(crate) fn lower(text: &str) -> String {
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    text.to_lowercase()
}

/// How many UTF-16 code units JavaScript counts in `text` (`String.prototype.length`).
pub(crate) fn utf16_len(text: &str) -> usize {
    if text.is_ascii() {
        return text.len();
    }
    text.chars().map(char::len_utf16).sum()
}

/// `a.localeCompare(b)` as Node's default locale orders the words and page addresses the
/// docs reader breaks ties between: ICU's root order for what they are made of - its
/// punctuation first, then digits, then Latin letters - and other characters after those,
/// by code point.
///
/// Node compared other scripts by ICU's root order too, which puts a few letters elsewhere
/// than their code point (Persian's `پ` after `ب`, Russian's `ё` beside `е`): a tie between
/// two words of those scripts, equally near a misspelt one and on as many pages, may be
/// broken the other way here.
pub(crate) fn locale_compare(a: &str, b: &str) -> Ordering {
    fn rank(c: char) -> u32 {
        // CLDR root's order of ASCII punctuation and symbols, before digits and letters.
        const PUNCTUATION: &str = "_-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";
        if let Some(at) = PUNCTUATION.find(c) {
            return at as u32;
        }
        match c {
            '0'..='9' => 0x100 + (c as u32 - '0' as u32),
            'a'..='z' => 0x200 + 2 * (c as u32 - 'a' as u32),
            'A'..='Z' => 0x201 + 2 * (c as u32 - 'A' as u32),
            _ => 0x1000 + c as u32,
        }
    }
    a.chars()
        .map(rank)
        .cmp(b.chars().map(rank))
        .then_with(|| a.cmp(b))
}

// ============================================================================
// Synonyms (DOCS_SEARCH_SYNONYMS)
// ============================================================================

/// A word or phrase the docs use for a word a reader types (`DocsSearchSynonym`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocsSearchSynonym {
    /// The word or phrase, as written in the list.
    pub words: String,
    /// A word start ("bereitschaft*"): every docs word it starts.
    pub is_word_start: bool,
}

/// A typed word, or a synonym's key, as the two are compared (`foldDocsSearchWord`): lower
/// case, and a Latin-script word without its accents ("caída" is "caida"). Other scripts
/// keep their marks: they are part of their letters.
pub fn fold_docs_search_word(word: &str) -> String {
    let lowered = lower(&nfkc(word));
    let lowered = lowered.trim_matches(is_js_space);
    let is_latin_word = !lowered.is_empty()
        && lowered.chars().all(|c| {
            c == '-' || (c.is_ascii() && c.is_ascii_alphanumeric()) || {
                !c.is_ascii() && (script_of(c) == Script::Latin || is_mark(c) || is_number(c))
            }
        });
    if !is_latin_word {
        return lowered.to_string();
    }
    without_marks(lowered)
}

type SynonymTable = HashMap<String, Vec<DocsSearchSynonym>>;

/// A language's synonyms as listed: each word with the words the docs use for it.
pub(crate) type SynonymList = &'static [(&'static str, &'static [&'static str])];

fn read_synonyms(lists: &[&[(&str, &[&str])]]) -> SynonymTable {
    let mut synonyms: SynonymTable = HashMap::new();
    for (at, list) in lists.iter().enumerate() {
        let is_fallback = at > 0;
        for (key, values) in list.iter() {
            let folded = fold_docs_search_word(key);
            // A word the language's own list answers is answered by it alone.
            if is_fallback && synonyms.contains_key(&folded) {
                continue;
            }
            let existing = synonyms.entry(folded).or_default();
            for value in values.iter() {
                let (words, is_word_start) = match value.strip_suffix('*') {
                    Some(start) => (start, true),
                    None => (*value, false),
                };
                if !existing.iter().any(|synonym| synonym.words == words) {
                    existing.push(DocsSearchSynonym {
                        words: words.to_string(),
                        is_word_start,
                    });
                }
            }
        }
    }
    synonyms
}

fn english_synonyms() -> &'static [(&'static str, &'static [&'static str])] {
    data::SYNONYMS
        .iter()
        .find(|(language, _)| *language == "en")
        .map_or(&[], |(_, list)| *list)
}

static SYNONYMS_BY_LANGUAGE: LazyLock<HashMap<&'static str, SynonymTable>> = LazyLock::new(|| {
    data::SYNONYMS
        .iter()
        .filter(|(language, _)| *language != "en")
        .map(|(language, own)| (*language, read_synonyms(&[own, english_synonyms()])))
        .collect()
});

static ENGLISH_SYNONYMS: LazyLock<SynonymTable> =
    LazyLock::new(|| read_synonyms(&[english_synonyms()]));

/// The synonyms `language`'s search reads, by folded key (`getDocsSearchSynonyms`): its own
/// list, then the English one for the words its own list does not answer. English, and a
/// language without a list, read the English list alone.
pub fn docs_search_synonyms(language: &str) -> &'static HashMap<String, Vec<DocsSearchSynonym>> {
    SYNONYMS_BY_LANGUAGE
        .get(language)
        .unwrap_or(&*ENGLISH_SYNONYMS)
}

// ============================================================================
// Question words (DOCS_SEARCH_QUESTION_WORDS)
// ============================================================================

static QUESTION_WORDS_BY_LANGUAGE: LazyLock<HashMap<&'static str, HashSet<String>>> =
    LazyLock::new(|| {
        data::QUESTION_WORDS
            .iter()
            .map(|(language, words)| {
                (
                    *language,
                    words
                        .iter()
                        .map(|word| fold_docs_search_word(word))
                        .collect(),
                )
            })
            .collect()
    });

static NO_WORDS: LazyLock<HashSet<String>> = LazyLock::new(HashSet::new);

/// `language`'s question words, folded as a typed word is compared
/// (`getDocsSearchQuestionWords`): none for English (the reader's own `QUESTION_WORDS` leave
/// English's out of every page and question) or a language without a list.
pub fn docs_search_question_words(language: &str) -> &'static HashSet<String> {
    QUESTION_WORDS_BY_LANGUAGE
        .get(language)
        .unwrap_or(&*NO_WORDS)
}

static QUESTION_PHRASES_BY_LANGUAGE: LazyLock<HashMap<&'static str, Vec<String>>> =
    LazyLock::new(|| {
        QUESTION_WORDS_BY_LANGUAGE
            .iter()
            .map(|(language, words)| {
                let mut phrases: Vec<String> = words
                    .iter()
                    .filter(|word| has_unspaced_script(word))
                    .cloned()
                    .collect();
                phrases.sort_by(|a, b| {
                    b.chars()
                        .count()
                        .cmp(&a.chars().count())
                        .then_with(|| locale_compare(a, b))
                });
                (*language, phrases)
            })
            .collect()
    });

/// `language`'s question words written without spaces (Chinese, Japanese), longest first
/// (`getDocsSearchQuestionPhrases`): cut out of what is typed wherever they stand.
pub fn docs_search_question_phrases(language: &str) -> &'static [String] {
    QUESTION_PHRASES_BY_LANGUAGE
        .get(language)
        .map_or(&[], Vec::as_slice)
}

static ASKING_WORDS_BY_LANGUAGE: LazyLock<HashMap<&'static str, HashSet<String>>> =
    LazyLock::new(|| {
        data::ASKING_WORDS
            .iter()
            .map(|(language, words)| {
                let folded = words.iter().map(|word| fold_docs_search_word(word));
                (*language, folded.collect())
            })
            .collect()
    });

/// Whether `word`, as typed, makes what was typed a question of `language`
/// (`isDocsSearchAskingWord`, #8334): "how", "what", "my". Written without spaces, wherever it
/// stands in it: "如何监控我的网站" holds "如何".
pub fn is_docs_search_asking_word(word: &str, language: &str) -> bool {
    let Some(asking) = ASKING_WORDS_BY_LANGUAGE.get(language) else {
        return false;
    };
    let folded = fold_docs_search_word(word);
    asking.contains(&folded)
        || (has_unspaced_script(&folded)
            && asking
                .iter()
                .any(|phrase| has_unspaced_script(phrase) && folded.contains(phrase.as_str())))
}

// ============================================================================
// Separable particles and compounding languages
// ============================================================================

static PARTICLES_BY_LANGUAGE: LazyLock<HashMap<&'static str, HashSet<&'static str>>> =
    LazyLock::new(|| {
        data::SEPARABLE_PARTICLES
            .iter()
            .map(|(language, words)| (*language, words.iter().copied().collect()))
            .collect()
    });

static NO_PARTICLES: LazyLock<HashSet<&'static str>> = LazyLock::new(HashSet::new);

/// The first parts of a verb a question of `language` writes after it
/// (`getDocsSearchSeparableParticles`): Dutch "uit" in "Hoe nodig ik een collega uit?".
pub fn docs_search_separable_particles(language: &str) -> &'static HashSet<&'static str> {
    PARTICLES_BY_LANGUAGE
        .get(language)
        .unwrap_or(&*NO_PARTICLES)
}

/// Whether `language` writes a thing's name as one word made of others, which a question asks
/// with the words apart (`DOCS_SEARCH_COMPOUNDING_LANGUAGES`): Danish, Norwegian, Swedish.
pub fn is_docs_search_compounding_language(language: &str) -> bool {
    data::COMPOUNDING_LANGUAGES.contains(&language)
}

// ============================================================================
// Word endings (DOCS_SEARCH_WORD_ENDINGS)
// ============================================================================

/// A language's endings as `data.rs` lists them (`DocsWordEndings`).
#[derive(Debug)]
pub(crate) struct WordEndingsData {
    /// Tried longest first; one is taken off.
    pub(crate) endings: &'static [&'static str],
    /// The fewest letters a word keeps once one is.
    pub(crate) shortest_stem: usize,
    /// An ending that needs more of the word left.
    pub(crate) longer_stems: &'static [(&'static str, usize)],
    /// The letters it is taken off.
    pub(crate) script: WordScript,
    /// A doubled consonant at the end is read as one.
    pub(crate) undoubles_consonants: bool,
    /// A doubled vowel before the last consonant is read as one.
    pub(crate) undoubles_vowels: bool,
    /// An ending read as another rather than taken off.
    pub(crate) rewrites: &'static [(&'static str, &'static str)],
    /// An ending kept where what is before it matches the pattern.
    pub(crate) kept_after: &'static [(&'static str, &'static str)],
    /// Words whose forms no ending meets, read as one.
    pub(crate) forms: Option<WordFormsData>,
    /// Where a compound word is joined, by its first word and the rest.
    pub(crate) compound_joint: Option<&'static str>,
    /// Endings come off one after another, not one alone.
    pub(crate) stacks_endings: bool,
    /// A word of another script its endings are written onto, the name first.
    pub(crate) written_onto: Option<&'static str>,
}

/// The forms no ending meets (`DocsWordForms`).
#[derive(Debug)]
pub(crate) struct WordFormsData {
    pub(crate) prefixes: &'static [&'static str],
    pub(crate) endings: &'static [&'static str],
    pub(crate) stems: &'static [(&'static str, &'static str)],
}

/// The forms no ending meets, ready to read (`DocsWordForms`).
#[derive(Debug)]
pub(crate) struct DocsWordForms {
    pub(crate) prefixes: &'static [&'static str],
    pub(crate) endings: &'static [&'static str],
    pub(crate) stems: HashMap<&'static str, &'static str>,
}

/// The endings a language's words are compared without, ready to take off.
#[derive(Debug)]
pub(crate) struct DocsWordEndings {
    pub(crate) data: &'static WordEndingsData,
    /// The endings and the rewritten ones, longest first (`longestFirst`).
    pub(crate) longest_first: Vec<&'static str>,
    pub(crate) longer_stems: HashMap<&'static str, usize>,
    pub(crate) rewrites: HashMap<&'static str, &'static str>,
    pub(crate) kept_after: HashMap<&'static str, Regex>,
    pub(crate) forms: Option<DocsWordForms>,
    pub(crate) compound_joint: Option<Regex>,
    pub(crate) written_onto: Option<Regex>,
}

impl DocsWordEndings {
    fn read(data: &'static WordEndingsData) -> Self {
        let mut longest_first: Vec<&'static str> = data
            .endings
            .iter()
            .copied()
            .chain(data.rewrites.iter().map(|(ending, _)| *ending))
            .collect();
        // A stable sort, as JavaScript's: endings of one length keep their order.
        longest_first.sort_by_key(|ending| std::cmp::Reverse(ending.chars().count()));
        Self {
            data,
            longest_first,
            longer_stems: data.longer_stems.iter().copied().collect(),
            rewrites: data.rewrites.iter().copied().collect(),
            kept_after: data
                .kept_after
                .iter()
                .filter_map(|(ending, pattern)| Some((*ending, Regex::new(pattern).ok()?)))
                .collect(),
            forms: data.forms.as_ref().map(|forms| DocsWordForms {
                prefixes: forms.prefixes,
                endings: forms.endings,
                stems: forms.stems.iter().copied().collect(),
            }),
            compound_joint: data
                .compound_joint
                .and_then(|pattern| Regex::new(pattern).ok()),
            written_onto: data
                .written_onto
                .and_then(|pattern| Regex::new(pattern).ok()),
        }
    }
}

static WORD_ENDINGS: LazyLock<HashMap<&'static str, DocsWordEndings>> = LazyLock::new(|| {
    data::WORD_ENDINGS
        .iter()
        .map(|(language, endings)| (*language, DocsWordEndings::read(endings)))
        .collect()
});

static ENGLISH_ENDINGS: LazyLock<DocsWordEndings> =
    LazyLock::new(|| DocsWordEndings::read(&data::ENGLISH_ENDINGS));

/// `language`'s own endings, whatever script a word is in (`DOCS_SEARCH_WORD_ENDINGS[language]`).
pub(crate) fn own_word_endings(language: &str) -> Option<&'static DocsWordEndings> {
    WORD_ENDINGS.get(language)
}

/// The endings `language`'s words are compared without, for `word` (`getDocsWordEndings`):
/// its own for a word of its own script, English's for a Latin-script word in a language of
/// another script (or a language the docs do not have), and none otherwise.
pub(crate) fn docs_word_endings(word: &str, language: &str) -> Option<&'static DocsWordEndings> {
    if let Some(own) = own_word_endings(language) {
        if own.data.script.writes(word) {
            return Some(own);
        }
    }
    is_latin_script_word(word).then_some(&*ENGLISH_ENDINGS)
}

// ============================================================================
// Typos
// ============================================================================

/// How many wrong letters a word may have and still find what it meant
/// (`getTypoAllowance`): none in a word of three letters or fewer, one up to seven, two from
/// eight. Counted in characters.
pub fn typo_allowance(word: &str) -> usize {
    match word.chars().count() {
        0..=3 => 0,
        4..=7 => 1,
        _ => 2,
    }
}

/// Whether `a` becomes `b` in at most `max` edits - a letter added, dropped, changed, or two
/// neighbours swapped - and how many (`isWithinEditDistance`); `None` when it takes more.
pub fn within_edit_distance(a: &str, b: &str, max: usize) -> Option<usize> {
    if a == b {
        return Some(0);
    }
    let left: Vec<char> = a.chars().collect();
    let right: Vec<char> = b.chars().collect();
    if left.len().abs_diff(right.len()) > max {
        return None;
    }
    let mut before_previous: Vec<usize> = Vec::new();
    let mut previous: Vec<usize> = (0..=right.len()).collect();
    for i in 1..=left.len() {
        let mut current: Vec<usize> = Vec::with_capacity(right.len() + 1);
        current.push(i);
        let mut row_minimum = i;
        for j in 1..=right.len() {
            let cost = usize::from(left[i - 1] != right[j - 1]);
            let mut value = (previous[j] + 1)
                .min(current[j - 1] + 1)
                .min(previous[j - 1] + cost);
            if i > 1 && j > 1 && left[i - 1] == right[j - 2] && left[i - 2] == right[j - 1] {
                if let Some(swapped) = before_previous.get(j - 2) {
                    value = value.min(swapped + 1);
                }
            }
            current.push(value);
            row_minimum = row_minimum.min(value);
        }
        if row_minimum > max {
            return None;
        }
        before_previous = previous;
        previous = current;
    }
    let distance = previous.get(right.len()).copied()?;
    (distance <= max).then_some(distance)
}

// ============================================================================
// The vocabulary (DocsVocabulary)
// ============================================================================

/// A word of a vocabulary a typed word matched (`DocsVocabularyMatch`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocsVocabularyMatch {
    /// The word.
    pub term: String,
    /// How many pages hold it.
    pub pages: u32,
    /// Wrong letters, for a typo; 0 for a word start.
    pub distance: usize,
}

/// Every word a language's docs hold, with how many pages hold it, laid out to find the
/// words a typed word starts or nearly spells (`DocsVocabulary`). A word the index lists that
/// no page holds - one only a nav group or a section's heading says - has 0 pages: the
/// vocabulary does not have it.
#[derive(Debug, Clone, Default)]
pub struct DocsVocabulary {
    sorted: Vec<Box<str>>,
    page_counts: Vec<u32>,
    // The places of the words pages hold, by their length in characters, in sorted order.
    by_length: HashMap<usize, Vec<u32>>,
}

impl DocsVocabulary {
    /// A vocabulary of `words` and how many pages hold each.
    #[cfg(any(test, feature = "testing"))]
    pub fn new(words: impl IntoIterator<Item = (String, u32)>) -> Self {
        let mut pairs: Vec<(String, u32)> = words.into_iter().collect();
        pairs.sort_by(|a, b| a.0.cmp(&b.0));
        pairs.dedup_by(|a, b| a.0 == b.0);
        let (sorted, page_counts): (Vec<String>, Vec<u32>) = pairs.into_iter().unzip();
        Self::from_sorted(
            sorted.into_iter().map(String::into_boxed_str).collect(),
            page_counts,
        )
    }

    /// A vocabulary of words already sorted, with their page counts by place.
    pub(crate) fn from_sorted(sorted: Vec<Box<str>>, page_counts: Vec<u32>) -> Self {
        let mut by_length: HashMap<usize, Vec<u32>> = HashMap::new();
        for (place, term) in sorted.iter().enumerate() {
            if page_counts.get(place).copied().unwrap_or(0) == 0 {
                continue;
            }
            by_length
                .entry(term.chars().count())
                .or_default()
                .push(place as u32);
        }
        Self {
            sorted,
            page_counts,
            by_length,
        }
    }

    /// How many words it lists, the ones no page holds too.
    pub fn size(&self) -> usize {
        self.sorted.len()
    }

    /// The word at `place` in sorted order.
    #[cfg(any(test, feature = "testing"))]
    pub fn term_at(&self, place: usize) -> Option<&str> {
        self.sorted.get(place).map(|term| &**term)
    }

    /// The place of `term` in sorted order: its number in the index.
    pub fn position_of(&self, term: &str) -> Option<usize> {
        self.sorted
            .binary_search_by(|probe| (**probe).cmp(term))
            .ok()
    }

    /// Whether a page holds `term`.
    pub fn has(&self, term: &str) -> bool {
        self.pages_holding(term) > 0
    }

    /// How many pages hold `term`.
    pub fn pages_holding(&self, term: &str) -> u32 {
        self.position_of(term)
            .and_then(|place| self.page_counts.get(place).copied())
            .unwrap_or(0)
    }

    /// The words that start with `start` (itself not included), most used first.
    pub fn starting_with(&self, start: &str, limit: usize) -> Vec<DocsVocabularyMatch> {
        if start.is_empty() {
            return Vec::new();
        }
        let first = self.sorted.partition_point(|probe| &**probe < start);
        let mut matches: Vec<DocsVocabularyMatch> = Vec::new();
        for (place, term) in self.sorted.iter().enumerate().skip(first) {
            if !term.starts_with(start) {
                break;
            }
            let pages = self.page_counts.get(place).copied().unwrap_or(0);
            if &**term != start && pages > 0 {
                matches.push(DocsVocabularyMatch {
                    term: term.to_string(),
                    pages,
                    distance: 0,
                });
            }
        }
        matches.sort_by(|a, b| {
            b.pages
                .cmp(&a.pages)
                .then_with(|| locale_compare(&a.term, &b.term))
        });
        matches.truncate(limit);
        matches
    }

    /// The words `word` spells with up to `max` wrong letters (itself not included), starting
    /// with the same letter, closest first, then most used.
    pub fn near(&self, word: &str, max: usize, limit: usize) -> Vec<DocsVocabularyMatch> {
        if max == 0 {
            return Vec::new();
        }
        let length = word.chars().count();
        let first: String = word.chars().next().map(String::from).unwrap_or_default();
        let mut matches: Vec<DocsVocabularyMatch> = Vec::new();
        for size in length.saturating_sub(max)..=length + max {
            // JavaScript counts from length - max, which may be below 0: no word is that short.
            if size + max < length {
                continue;
            }
            for &place in self.by_length.get(&size).map_or(&[][..], Vec::as_slice) {
                let Some(term) = self.sorted.get(place as usize) else {
                    continue;
                };
                // A typo is rarely the first letter, and keeping it cuts out near-misses.
                if &**term == word || !term.starts_with(first.as_str()) {
                    continue;
                }
                if let Some(distance) = within_edit_distance(word, term, max) {
                    matches.push(DocsVocabularyMatch {
                        term: term.to_string(),
                        pages: self.page_counts.get(place as usize).copied().unwrap_or(0),
                        distance,
                    });
                }
            }
        }
        matches.sort_by(|a, b| {
            a.distance
                .cmp(&b.distance)
                .then_with(|| b.pages.cmp(&a.pages))
                .then_with(|| locale_compare(&a.term, &b.term))
        });
        matches.truncate(limit);
        matches
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pattern_of_the_lists_is_read() {
        for (language, data) in data::WORD_ENDINGS {
            let endings = DocsWordEndings::read(data);
            assert_eq!(
                endings.kept_after.len(),
                data.kept_after.len(),
                "{language}"
            );
            assert_eq!(
                endings.compound_joint.is_some(),
                data.compound_joint.is_some(),
                "{language}"
            );
            assert_eq!(
                endings.written_onto.is_some(),
                data.written_onto.is_some(),
                "{language}"
            );
        }
    }

    #[test]
    fn letters_marks_numbers_and_scripts_are_javascripts() {
        for (c, word) in [
            ('a', true),
            ('é', true),
            ('_', false),
            ('-', false),
            ('\u{0301}', true),
            ('\u{093F}', true),
            ('٣', true),
            ('Ⅳ', true),
            ('Ⓐ', false),
            ('·', false),
            ('\u{200C}', false),
        ] {
            assert_eq!(is_word_char(c), word, "{c:?}");
        }
        assert!(has_unspaced_script("监控"));
        assert!(has_unspaced_script("ウェブ"));
        assert!(has_unspaced_script("する"));
        assert!(!has_unspaced_script("ー"));
        assert!(!has_unspaced_script("웹사이트"));
        assert!(WordScript::Hangul.writes("웹사이트를"));
        assert!(!WordScript::Hangul.writes("slack을"));
        assert!(WordScript::Cyrillic.writes("сайта"));
        assert!(WordScript::Latin.writes("caída"));
        assert!(!WordScript::Latin.writes("on-call"));
    }

    fn endings_of(language: &str) -> Result<&'static DocsWordEndings, String> {
        own_word_endings(language).ok_or_else(|| format!("{language} has no endings"))
    }

    /// Node's DocsSearchWords.test.ts, "the word endings" (#7875, #8335, #8775).
    #[test]
    fn the_word_endings_are_every_spaced_language_s_each_listed_once() -> Result<(), String> {
        let mut listed: Vec<&str> = data::WORD_ENDINGS
            .iter()
            .map(|(language, _)| *language)
            .collect();
        listed.sort_unstable();
        // Written without spaces: no endings to take off.
        let mut spaced: Vec<&str> = crate::docs::SUPPORTED_DOCS_LANGUAGES
            .iter()
            .map(|language| language.code)
            .filter(|code| !["ja", "zh-CN", "zh-TW"].contains(code))
            .collect();
        spaced.sort_unstable();
        assert_eq!(listed, spaced);
        for (language, forms) in data::WORD_ENDINGS {
            assert!(!forms.endings.is_empty(), "{language}");
            let once: HashSet<&str> = forms.endings.iter().copied().collect();
            assert_eq!(once.len(), forms.endings.len(), "{language}");
            assert!(forms.shortest_stem >= 2, "{language}");
        }
        assert_eq!(
            data::ENGLISH_ENDINGS.endings,
            &["ing", "ers", "ed", "es", "en", "er", "s", "e"]
        );
        assert_eq!(
            endings_of("en")?.data.endings,
            data::ENGLISH_ENDINGS.endings
        );
        // German keeps every one of English's, as it had them (#7875), and adds a verb's in
        // -ieren (#8775).
        let german = endings_of("de")?;
        for ending in data::ENGLISH_ENDINGS
            .endings
            .iter()
            .chain(&["ieren", "ation", "ierung"])
        {
            assert!(german.data.endings.contains(ending), "{ending}");
        }
        // A compound joined at the "s" after -ung, -tion, -heit, -keit, -schaft or -ität, with a
        // word on either side.
        let joint = german
            .compound_joint
            .as_ref()
            .ok_or("German has no compounds")?;
        let mut captures = joint.create_captures();
        joint.captures("eskalationsregeln", &mut captures);
        let group = |at: usize| {
            captures
                .get_group(at)
                .and_then(|span| "eskalationsregeln".get(span.range()))
        };
        assert_eq!((group(1), group(2)), (Some("eskalation"), Some("regeln")));
        assert!(!joint.is_match("versionsnummer"));
        assert!(!joint.is_match("rechnungs"));
        Ok(())
    }

    #[test]
    fn a_word_is_read_with_its_language_s_endings_english_s_for_a_latin_word_and_none_otherwise(
    ) -> Result<(), String> {
        let is = |found: Option<&'static DocsWordEndings>, expected: &DocsWordEndings| {
            found.is_some_and(|found| std::ptr::eq(found, expected))
        };
        assert!(is(docs_word_endings("сайта", "ru"), endings_of("ru")?));
        assert!(is(docs_word_endings("monitors", "ru"), &ENGLISH_ENDINGS));
        assert!(is(docs_word_endings("monitors", "sv"), endings_of("sv")?));
        assert!(docs_word_endings("сайта", "en").is_none());
        assert!(docs_word_endings("監視", "ja").is_none());
        assert!(is(docs_word_endings("monitors", "ja"), &ENGLISH_ENDINGS));
        assert!(is(docs_word_endings("monitors", ""), &ENGLISH_ENDINGS));
        assert!(is(
            docs_word_endings("monitors", "constructor"),
            &ENGLISH_ENDINGS
        ));
        // The languages that write compounds are docs languages, and neither German (#7875)
        // nor Dutch (#8335).
        for language in data::COMPOUNDING_LANGUAGES {
            assert!(
                crate::docs::is_supported_docs_language(language),
                "{language}"
            );
        }
        assert!(!is_docs_search_compounding_language("de"));
        assert!(!is_docs_search_compounding_language("nl"));
        Ok(())
    }

    /// The forms no ending meets (#8335): an ending read as another, one kept after some
    /// letters, and the verbs and nouns whose stems differ.
    #[test]
    fn an_ending_is_read_as_another_only_where_it_is_no_ending_of_the_language_s_own() {
        for (language, forms) in data::WORD_ENDINGS {
            for (ending, _) in forms.rewrites {
                assert!(!forms.endings.contains(ending), "{language}: {ending}");
            }
            for (ending, _) in forms.kept_after {
                let has = forms.endings.contains(ending)
                    || forms
                        .rewrites
                        .iter()
                        .any(|(rewritten, _)| rewritten == ending);
                assert!(has, "{language}: {ending}");
            }
            let Some(listed) = &forms.forms else {
                continue;
            };
            let endings: HashSet<&str> = listed.endings.iter().copied().collect();
            assert_eq!(endings.len(), listed.endings.len(), "{language}");
            let prefixes: HashSet<&str> = listed.prefixes.iter().copied().collect();
            assert_eq!(prefixes.len(), listed.prefixes.len(), "{language}");
            for (stem, read_as) in listed.stems {
                assert!(forms.script.writes(stem), "{language}: {stem}");
                assert!(forms.script.writes(read_as), "{language}: {read_as}");
            }
        }
    }

    #[test]
    fn persian_korean_and_russian_verbs_hindi_and_swedish_plurals_and_korean_particles_are_read(
    ) -> Result<(), String> {
        let stem_of = |language: &str, stem: &str| -> Result<Option<&'static str>, String> {
            Ok(endings_of(language)?
                .forms
                .as_ref()
                .and_then(|forms| forms.stems.get(stem).copied()))
        };
        assert_eq!(stem_of("fa", "ساز")?, Some("ساخت"));
        assert!(endings_of("fa")?.data.stacks_endings);
        assert_eq!(stem_of("ko", "만드")?, Some("만들"));
        assert_eq!(stem_of("ru", "настройк")?, Some("настро"));
        assert_eq!(endings_of("hi")?.rewrites.get("ियाँ").copied(), Some("ि"));
        let kept = endings_of("sv")?
            .kept_after
            .get("or")
            .ok_or("Swedish keeps no -or")?;
        assert!(kept.is_match("monit"));
        assert!(!kept.is_match("statussid"));
        let onto = endings_of("ko")?
            .written_onto
            .as_ref()
            .ok_or("Korean writes onto no name")?;
        assert!(onto.is_match("slack을"));
        // Only a Latin name: a Korean word with its particle is its own script's.
        assert!(!onto.is_match("모니터를"));
        // Persian does not read "دادن" (give): its "داده" (given) is the docs' "داده" (data).
        assert_eq!(stem_of("fa", "داد")?, None);
        assert!(!WordScript::Latin.writes(""));
        assert_eq!(locale_compare("alert", "alert"), Ordering::Equal);
        // Exercise DocsVocabulary::near skipping out-of-range place & non-matching first char / self.
        let mut by_len = HashMap::new();
        by_len.insert(5, vec![0u32, 1, 99]);
        let vocab = DocsVocabulary {
            sorted: vec!["alert".into(), "blert".into()],
            page_counts: vec![2, 1],
            by_length: by_len,
        };
        assert!(vocab.near("alert", 1, 5).is_empty());
        Ok(())
    }
}
