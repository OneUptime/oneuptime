//! The docs, as an AI reads them (Node's `FeatureSet/Docs/Utils/AIDocsReader.ts`, #6828): the
//! pages this server's docs site serves, in the reader's language where a page is translated
//! and in English where it is not - the copy the docs site itself shows.
//!
//! [`DocsAiReader::search`] reads every page in the nav in full - its title, headings, first
//! paragraph and body - so "get a text when my site is down" finds the page that says how, not
//! only one named after it. Words most pages hold weigh little; a page's title and headings
//! weigh most. Each hit names the section that matched best. A word a question misspells is
//! read as the docs word it nearly spells, and a reader's word for what the docs call
//! otherwise ("pager") as the docs' word ([`super::search_words`]).
//! [`DocsAiReader::read_page`] reads a page whole, its placeholders filled in.
//!
//! The MCP server's and Ask AI's `search_docs` and `read_docs` read the docs through it, and the
//! docs' own search box ranks the same indexes its own way ([`super::search`]). Its words,
//! ranking and answers are Node's: the tests hold them to Node's own tests of the reader, over
//! the docs in this repository.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use parking_lot::Mutex;
use serde::Serialize;
use tokio::sync::watch;

use super::ai_index::{
    DocsAiLanguageIndex, DocsIndexBuilder, DocsIndexPageInput, DocsIndexSectionInput,
    IN_PAGE_GROUP, IN_PAGE_HEADINGS, IN_PAGE_SUMMARY, IN_PAGE_TITLE, IN_SECTION_TITLE,
};
use super::ai_markdown::{
    js_trim, parse_glossary, plain_text_of_docs, split_docs_body, summarize_docs_page, GlossaryTerm,
};
use super::search_words::{
    docs_search_question_phrases, docs_search_question_words, docs_search_separable_particles,
    docs_search_synonyms, docs_word_endings, fold_docs_search_word, has_unspaced_script,
    is_docs_search_compounding_language, is_latin_script_word, is_number, is_word_char,
    locale_compare, lower, nfkc, own_word_endings, typo_allowance, utf16_len, without_marks,
    DocsWordEndings, DocsWordForms,
};
use super::views::translate;
use super::{
    is_js_space, is_supported_docs_language, DocsContentStore, DocsLocaleStrings, DocsNavGroup,
    DocsPlaceholderContext, DEFAULT_DOCS_LANGUAGE,
};

/// How old a language's index may be before a search builds the next one behind it.
pub const DOCS_INDEX_TTL: Duration = Duration::from_secs(10 * 60);
/// How long a language's index is kept with no search in it (`DOCS_INDEX_IDLE_MS`, #8818): a
/// server asked in a language once a day does not keep its index for the other 23 hours.
pub const DOCS_INDEX_IDLE: Duration = Duration::from_secs(30 * 60);
/// How often the indexes kept are looked over for ones nobody has searched in a while.
pub const DOCS_INDEX_IDLE_CHECK: Duration = Duration::from_secs(5 * 60);
/// The Glossary's page, whose terms' other names are indexed as sections of their own.
pub const GLOSSARY_PAGE: &str = "introduction/glossary";

/// How much more a page named exactly what is asked counts.
const EXACT_NAME_BOOST: f64 = 1.5;
/// What a page's name counts for when the question asks about none of its other words.
const NAME_SHARE_FLOOR: f64 = 0.75;
/// A hyphenated word of more parts than this (an id, a version) is not read joined.
const MOST_JOINED_PARTS: usize = 4;
const MIN_CODE_IDENTIFIER_LENGTH: usize = 3;
const MAX_CODE_IDENTIFIER_LENGTH: usize = 80;
/// The stems one reader remembers before it reads them afresh (`STEM_MEMO_LIMIT`).
const STEM_MEMO_LIMIT: usize = 100_000;

/// Words a question is phrased with rather than about, in English (`QUESTION_WORDS`): left out
/// of every page and every question, whatever its language. Another language's are left out of
/// a question only ([`docs_search_question_words`]).
const QUESTION_WORDS: &[&str] = &[
    "a", "an", "and", "are", "be", "can", "do", "does", "for", "how", "i", "in", "is", "it", "me",
    "my", "of", "on", "or", "the", "there", "this", "that", "to", "we", "what", "when", "where",
    "which", "who", "why", "with", "you", "your",
];

/// Dotted identifiers ending in one of these are a host or a file, not a key.
const IGNORED_DOTTED_SUFFIXES: &[&str] = &[
    "com", "org", "net", "io", "edu", "gov", "png", "svg", "jpg", "jpeg", "gif", "webp", "ico",
];

// ============================================================================
// Answers
// ============================================================================

/// A section of a page: its heading and its anchor (`AIDocsSection`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DocsAiSection {
    /// The heading, as plain text.
    pub title: String,
    /// Its anchor on the page.
    pub anchor: String,
}

/// A page a search found (`AIDocsSearchHit`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DocsAiSearchHit {
    /// Its address under `/docs/<lang>/`, e.g. `monitor/website-monitor`.
    pub page: String,
    /// Its title, in the language searched.
    pub title: String,
    /// Its nav group, in the language searched.
    pub group: String,
    /// Its first paragraph.
    pub summary: String,
    /// The language of the copy read: English for a page not translated yet.
    pub language: String,
    /// The section that matched best, when one did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub section: Option<DocsAiSection>,
}

/// A page, read whole (`AIDocsPage`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DocsAiPage {
    /// Its address under `/docs/<lang>/`.
    pub page: String,
    /// Its title, in the language asked for.
    pub title: String,
    /// Its nav group, in the language asked for.
    pub group: String,
    /// The language of the copy read.
    pub language: String,
    /// Its Markdown, without its title line, its placeholders filled in.
    pub markdown: String,
    /// Its h2 and h3 headings.
    pub sections: Vec<DocsAiSection>,
}

// ============================================================================
// Words (stemDocsWord, tokenizeForDocs and the rest)
// ============================================================================

/// A word as one of the forms its language lists (`readWordForm`): the stem it is read as,
/// when the word is one of `forms.stems` itself or with one of `forms.prefixes` before it and
/// one of `forms.endings` after it.
fn read_word_form(word: &str, forms: Option<&DocsWordForms>) -> Option<String> {
    let forms = forms?;
    for prefix in std::iter::once("").chain(forms.prefixes.iter().copied()) {
        let Some(rest) = word.strip_prefix(prefix) else {
            continue;
        };
        for ending in std::iter::once("").chain(forms.endings.iter().copied()) {
            if !rest.ends_with(ending) || rest.len() == ending.len() {
                continue;
            }
            let stem = &rest[..rest.len() - ending.len()];
            if let Some(read) = forms.stems.get(stem) {
                return Some((*read).to_string());
            }
        }
    }
    None
}

/// `word` without the longest of its endings that may come off (`takeEndingOff`).
fn take_ending_off(word: &str, forms: &DocsWordEndings) -> Option<String> {
    let length = word.chars().count();
    for &ending in &forms.longest_first {
        if !word.ends_with(ending) {
            continue;
        }
        let shortest = forms
            .data
            .shortest_stem
            .max(forms.longer_stems.get(ending).copied().unwrap_or(0));
        let before = &word[..word.len() - ending.len()];
        if length - ending.chars().count() >= shortest
            && !forms
                .kept_after
                .get(ending)
                .is_some_and(|pattern| pattern.is_match(before))
        {
            let rewrite = forms.rewrites.get(ending).copied().unwrap_or("");
            return Some(format!("{before}{rewrite}"));
        }
    }
    None
}

const DOUBLED_CONSONANTS: &str = "bcdfghjklmnpqrstvwxz";

/// A stem's doubled letters read as one (`undouble`), keeping it long enough.
fn undouble(stem: &str, forms: &DocsWordEndings) -> String {
    let mut undoubled: Vec<char> = stem.chars().collect();
    let length = undoubled.len();
    if forms.data.undoubles_consonants && length >= 2 {
        let (a, b) = (undoubled[length - 2], undoubled[length - 1]);
        if a == b && DOUBLED_CONSONANTS.contains(a) {
            undoubled.pop();
        }
    }
    let length = undoubled.len();
    if forms.data.undoubles_vowels && length >= 3 {
        let (a, b, c) = (
            undoubled[length - 3],
            undoubled[length - 2],
            undoubled[length - 1],
        );
        if a == b && "aeou".contains(a) && DOUBLED_CONSONANTS.contains(c) {
            undoubled.remove(length - 2);
        }
    }
    let undoubled: String = undoubled.into_iter().collect();
    if utf16_len(&undoubled) >= forms.data.shortest_stem {
        undoubled
    } else {
        stem.to_string()
    }
}

/// A word of another script with `language`'s ending written onto it (`stemWrittenOnto`):
/// Korean "slack을" is "slack", read as a Latin-script word is.
fn stem_written_onto(word: &str, language: &str) -> Option<String> {
    let own = own_word_endings(language)?;
    let pattern = own.written_onto.as_ref()?;
    let mut captures = pattern.create_captures();
    pattern.captures(word, &mut captures);
    let name = captures.get_group(1)?;
    let ending = captures.get_group(2)?;
    if !own.data.endings.contains(&&word[ending.range()]) {
        return None;
    }
    Some(read_docs_word_stem(&word[name.range()], language))
}

/// A word as both a question and a page are compared by (`stemDocsWord`): lowercase already,
/// a Latin-script word without its accents, and without one ending of `language` (more for a
/// language whose endings stack), so "monitors" finds "monitor" and Russian "сайта" finds
/// "сайт". A word of a script its language has no endings for is compared as written.
#[cfg(any(test, feature = "testing"))]
pub fn stem_docs_word(word: &str, language: &str) -> String {
    read_docs_word_stem(word, language)
}

fn read_docs_word_stem(word: &str, language: &str) -> String {
    let Some(forms) = docs_word_endings(word, language) else {
        return stem_written_onto(word, language).unwrap_or_else(|| word.to_string());
    };
    let folded = if is_latin_script_word(word) {
        without_marks(word)
    } else {
        word.to_string()
    };
    if let Some(form) = read_word_form(&folded, forms.forms.as_ref()) {
        return form;
    }
    let mut stem = folded.clone();
    let mut next = take_ending_off(&folded, forms);
    while let Some(taken) = next {
        stem = taken;
        next = if forms.data.stacks_endings {
            take_ending_off(&stem, forms)
        } else {
            None
        };
        if next
            .as_deref()
            .is_some_and(|further| utf16_len(further) >= utf16_len(&stem))
        {
            next = None;
        }
    }
    let stem = undouble(&stem, forms);
    read_word_form(&stem, forms.forms.as_ref()).unwrap_or(stem)
}

/// The two words a compound of `language` is joined from, where it marks the joint
/// (`compoundParts`): German "eskalationsregeln" is "eskal" and "regeln".
fn compound_parts(word: &str, language: &str) -> Vec<String> {
    let Some(pattern) = own_word_endings(language).and_then(|own| own.compound_joint.as_ref())
    else {
        return Vec::new();
    };
    let mut captures = pattern.create_captures();
    pattern.captures(word, &mut captures);
    match (captures.get_group(1), captures.get_group(2)) {
        (Some(first), Some(rest)) => vec![
            read_docs_word_stem(&word[first.range()], language),
            read_docs_word_stem(&word[rest.range()], language),
        ],
        _ => Vec::new(),
    }
}

/// The words of what was typed or written, as they come (`splitDocsWords`): each run of
/// letters, marks and digits between spaces and punctuation, a hyphenated word as one.
pub fn split_docs_words(text: &str) -> Vec<String> {
    lower(&nfkc(text))
        .split(|c: char| !(c == '-' || is_word_char(c)))
        .filter(|chunk| chunk.chars().any(|c| c != '-'))
        .map(str::to_string)
        .collect()
}

/// Exact technical identifiers inside prose or code (`extractDocsCodeIdentifiers`, #11893):
/// environment variables, snake_case keys and dotted Helm and OpenTelemetry paths, in lower
/// case, so searching one finds the page defining it.
pub fn extract_docs_code_identifiers(text: &str) -> Vec<String> {
    if text.is_empty() || (!text.contains('_') && !text.contains('.')) {
        return Vec::new();
    }
    let normalized: Vec<char> = lower(&without_urls(&nfkc(text))).chars().collect();
    let mut identifiers: Vec<String> = Vec::new();
    for token in snake_identifiers(&normalized) {
        if (MIN_CODE_IDENTIFIER_LENGTH..=MAX_CODE_IDENTIFIER_LENGTH).contains(&token.len()) {
            identifiers.push(token);
        }
    }
    for token in dotted_identifiers(&normalized) {
        if !(MIN_CODE_IDENTIFIER_LENGTH..=MAX_CODE_IDENTIFIER_LENGTH).contains(&token.len()) {
            continue;
        }
        let last = token.rsplit('.').next().unwrap_or("");
        if IGNORED_DOTTED_SUFFIXES.contains(&last) {
            continue;
        }
        identifiers.push(token);
    }
    identifiers
}

/// `text` with each address a space (`/https?:\/\/\S+/gi`).
fn without_urls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let starts = rest
            .get(..4)
            .is_some_and(|head| head.eq_ignore_ascii_case("http"));
        if starts {
            let after = &rest[4..];
            let after = match after.as_bytes().first() {
                Some(b's' | b'S') if !after.starts_with("://") => &after[1..],
                _ => after,
            };
            if let Some(address) = after.strip_prefix("://") {
                let length = address
                    .char_indices()
                    .find(|(_, c)| is_js_space(*c))
                    .map_or(address.len(), |(at, _)| at);
                if length > 0 {
                    out.push(' ');
                    rest = &address[length..];
                    continue;
                }
            }
        }
        let Some(c) = rest.chars().next() else {
            break;
        };
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// JavaScript's `\w` without the `u` flag.
fn is_ascii_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The snake_case identifiers of `text` (`/\b[a-z][a-z0-9]*(?:_[a-z0-9]+)+\b/g`).
fn snake_identifiers(text: &[char]) -> Vec<String> {
    let is_part = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    let mut found: Vec<String> = Vec::new();
    let mut i = 0;
    while i < text.len() {
        let starts = text[i].is_ascii_lowercase() && (i == 0 || !is_ascii_word(text[i - 1]));
        if starts {
            let mut end = i + 1;
            while end < text.len() && is_part(text[end]) {
                end += 1;
            }
            let mut parts = 0;
            while end + 1 < text.len() && text[end] == '_' && is_part(text[end + 1]) {
                end += 2;
                while end < text.len() && is_part(text[end]) {
                    end += 1;
                }
                parts += 1;
            }
            if parts > 0 && text.get(end).is_none_or(|&c| !is_ascii_word(c)) {
                found.push(text[i..end].iter().collect());
                i = end;
                continue;
            }
        }
        i += 1;
    }
    found
}

/// The dotted identifiers of `text`
/// (`/(?<![a-z0-9_./:-])[a-z][a-z0-9-]*(?:\.[a-z][a-z0-9-]*)+(?![a-z0-9_./-])/g`).
fn dotted_identifiers(text: &[char]) -> Vec<String> {
    let is_part = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    let mut found: Vec<String> = Vec::new();
    let mut i = 0;
    while i < text.len() {
        let free_before = i == 0
            || !(text[i - 1].is_ascii_lowercase()
                || text[i - 1].is_ascii_digit()
                || matches!(text[i - 1], '_' | '.' | '/' | ':' | '-'));
        if free_before && text[i].is_ascii_lowercase() {
            let mut end = i + 1;
            while end < text.len() && is_part(text[end]) {
                end += 1;
            }
            let mut parts = 0;
            while end + 1 < text.len() && text[end] == '.' && text[end + 1].is_ascii_lowercase() {
                end += 2;
                while end < text.len() && is_part(text[end]) {
                    end += 1;
                }
                parts += 1;
            }
            let free_after = text.get(end).is_none_or(|&c| {
                !(c.is_ascii_lowercase()
                    || c.is_ascii_digit()
                    || matches!(c, '_' | '.' | '/' | '-'))
            });
            if parts > 0 && free_after {
                found.push(text[i..end].iter().collect());
                i = end;
                continue;
            }
        }
        i += 1;
    }
    found
}

/// Reads words as one language's index does, remembering each word's stem: a language's docs
/// write about a million words of some 15,000 to 52,000 different ones. What it reads is what
/// [`tokenize_for_docs`] and [`stem_docs_word`] read, sooner for text of many words.
#[derive(Debug)]
pub struct DocsStemmer {
    language: String,
    stems: HashMap<String, String>,
    compounds: HashMap<String, Vec<String>>,
}

impl DocsStemmer {
    /// A reader of `language`'s words, remembering none yet.
    pub fn new(language: &str) -> Self {
        Self {
            language: language.to_string(),
            stems: HashMap::new(),
            compounds: HashMap::new(),
        }
    }

    /// `word`, a word as [`split_docs_words`] reads it, without its ending ([`stem_docs_word`]).
    pub fn stem(&mut self, word: &str) -> String {
        if let Some(stem) = self.stems.get(word) {
            return stem.clone();
        }
        let stem = read_docs_word_stem(word, &self.language);
        if self.stems.len() >= STEM_MEMO_LIMIT {
            self.stems.clear();
        }
        self.stems.insert(word.to_string(), stem.clone());
        stem
    }

    fn compound_parts(&mut self, word: &str) -> Vec<String> {
        if own_word_endings(&self.language).is_none_or(|own| own.compound_joint.is_none()) {
            return Vec::new();
        }
        if let Some(parts) = self.compounds.get(word) {
            return parts.clone();
        }
        let parts = compound_parts(word, &self.language);
        if self.compounds.len() >= STEM_MEMO_LIMIT {
            self.compounds.clear();
        }
        self.compounds.insert(word.to_string(), parts.clone());
        parts
    }

    /// A hyphenated word read joined (`joinedWords`): "on-call" as "oncall".
    fn joined_words(&mut self, parts: &[&str]) -> Vec<String> {
        if parts.len() < 2
            || parts.len() > MOST_JOINED_PARTS
            || parts.iter().any(|part| has_unspaced_script(part))
            || parts
                .iter()
                .all(|part| !part.is_empty() && part.chars().all(is_number))
        {
            return Vec::new();
        }
        let mut joined: Vec<String> = Vec::new();
        for size in 2..=parts.len() {
            for start in 0..=parts.len() - size {
                joined.push(self.stem(&parts[start..start + size].concat()));
            }
        }
        joined
    }

    /// The words of `text` as the index compares them ([`tokenize_for_docs`]).
    pub fn tokenize(&mut self, text: &str) -> Vec<String> {
        let mut terms: Vec<String> = Vec::new();
        for chunk in split_docs_words(text) {
            let words: Vec<&str> = chunk.split('-').filter(|word| !word.is_empty()).collect();
            for word in &words {
                if has_unspaced_script(word) {
                    let characters: Vec<char> = word.chars().collect();
                    if characters.len() == 1 {
                        terms.push((*word).to_string());
                        continue;
                    }
                    for pair in characters.windows(2) {
                        terms.push(pair.iter().collect());
                    }
                    continue;
                }
                if utf16_len(word) < 2 || QUESTION_WORDS.contains(word) {
                    continue;
                }
                terms.push(self.stem(word));
                terms.extend(self.compound_parts(word));
            }
            terms.extend(self.joined_words(&words));
        }
        terms.extend(extract_docs_code_identifiers(text));
        terms
    }
}

/// The words of a page, or of what was typed, as `language`'s index compares them
/// (`tokenizeForDocs`): English's question words left out, Chinese and Japanese read in pairs
/// of characters, a hyphenated word also read joined, and code identifiers read whole.
#[cfg(any(test, feature = "testing"))]
pub fn tokenize_for_docs(text: &str, language: &str) -> Vec<String> {
    DocsStemmer::new(language).tokenize(text)
}

/// A word of what was typed without the question words written into it, for a language
/// written without spaces (`cutQuestionWords`): "如何监控我的网站" is "监控" and "网站".
pub fn cut_question_words(word: &str, language: &str) -> Vec<String> {
    if !has_unspaced_script(word) {
        return vec![word.to_string()];
    }
    let phrases = docs_search_question_phrases(language);
    let mut pieces: Vec<String> = Vec::new();
    let mut piece = String::new();
    let mut at = 0;
    while at < word.len() {
        let rest = &word[at..];
        if let Some(phrase) = phrases
            .iter()
            .find(|phrase| rest.starts_with(phrase.as_str()))
        {
            if !piece.is_empty() {
                pieces.push(std::mem::take(&mut piece));
            }
            at += phrase.len();
            continue;
        }
        let Some(c) = rest.chars().next() else {
            break;
        };
        piece.push(c);
        at += c.len_utf8();
    }
    if !piece.is_empty() {
        pieces.push(piece);
    }
    pieces
}

/// The words of a question without the ones it is phrased with in its language
/// (`splitQuestionWords`), each as typed.
pub fn split_question_words(query: &str, language: &str) -> Vec<String> {
    let question_words = docs_search_question_words(language);
    split_docs_words(query)
        .into_iter()
        .flat_map(|word| {
            if question_words.contains(&fold_docs_search_word(&word)) {
                Vec::new()
            } else {
                cut_question_words(&word, language)
            }
        })
        .collect()
}

/// `terms`, each once, in the order they come.
pub(super) fn unique(terms: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    terms
        .into_iter()
        .filter(|term| seen.insert(term.clone()))
        .collect()
}

/// A question's words, as `language`'s index compares them (`tokenizeQueryForDocs`): without
/// the words it is phrased with, with the docs' words for a newcomer's ("a text" is an SMS,
/// "2fa" two-factor authentication), each once.
pub fn tokenize_query_for_docs(query: &str, language: &str) -> Vec<String> {
    let resolved = if language.is_empty() {
        DEFAULT_DOCS_LANGUAGE
    } else {
        language
    };
    let synonyms = docs_search_synonyms(resolved);
    let particles = docs_search_separable_particles(resolved);
    // A verb's first part is read joined to the verb (compoundsOf), never alone.
    let words: Vec<String> = split_question_words(query, resolved)
        .into_iter()
        .filter(|word| !particles.contains(fold_docs_search_word(word).as_str()))
        .collect();
    let other_words: Vec<String> = words
        .iter()
        .flat_map(|word| {
            synonyms
                .get(&fold_docs_search_word(word))
                .map(|list| {
                    list.iter()
                        .filter(|synonym| !synonym.is_word_start)
                        .map(|synonym| synonym.words.clone())
                        .collect::<Vec<String>>()
                })
                .unwrap_or_default()
        })
        .collect();
    let mut stemmer = DocsStemmer::new(resolved);
    let mut terms = stemmer.tokenize(&words.join(" "));
    terms.extend(stemmer.tokenize(&other_words.join(" ")));
    unique(terms)
}

/// What a question asks for, as its words read, in one order (`asAsked`).
pub(crate) fn as_asked(query: &str, language: &str) -> String {
    let mut terms = unique(tokenize_query_for_docs(query, language));
    terms.sort();
    terms.join(" ")
}

/// A page's address under `/docs/<lang>/`, from what may be passed for it
/// (`normalizeDocsPage`): "monitor/website-monitor", "/docs/de/monitor/website-monitor#ssl" or
/// a full address. `None` for anything that cannot be one.
pub fn normalize_docs_page(value: &str) -> Option<String> {
    let mut page: &str = js_trim(value);
    if let Some(at) = page.find("/docs/") {
        page = &page[at + "/docs/".len()..];
    }
    page = page.split('#').next().unwrap_or("");
    page = page.split('?').next().unwrap_or("");
    page = page.trim_matches('/');
    let first = page.split('/').next().unwrap_or("");
    if is_supported_docs_language(first) && page.contains('/') {
        page = &page[first.len() + 1..];
    }
    let page = page.strip_suffix(".md").unwrap_or(page);
    let valid = !page.is_empty()
        && page.split('/').all(|segment| {
            !segment.is_empty()
                && segment
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        });
    valid.then(|| page.to_string())
}

// ============================================================================
// The docs on disk, and building a language's index from them
// ============================================================================

/// A page the nav lists, by its address under `/docs/<lang>/`, with its group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocsAiNavPage {
    /// Its address, e.g. `monitor/website-monitor`.
    pub page: String,
    /// Its link's English title: its key in the locales' `navLinks`.
    pub link_title: String,
    /// Its group's English title: its key in the locales' `navGroups`.
    pub group_title: String,
    /// A guide (`NavLink.isGuide`).
    pub is_guide: bool,
}

/// What the reader reads: the nav, the pages and the locales' words for their titles.
#[derive(Debug, Clone, Default)]
pub struct DocsAiSource {
    /// Every page the nav lists, each once, in the nav's order (`getNavPages`).
    pub pages: Vec<DocsAiNavPage>,
    /// The pages' Markdown, with English for a page not translated.
    pub content: DocsContentStore,
    /// Each docs language's words for the nav's titles.
    pub locales: HashMap<String, DocsLocaleStrings>,
}

impl DocsAiSource {
    /// The docs of `nav`, read from `content`, titled from `locales`.
    pub fn new(
        nav: &[DocsNavGroup],
        content: DocsContentStore,
        locales: HashMap<String, DocsLocaleStrings>,
    ) -> Self {
        let mut pages: Vec<DocsAiNavPage> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for group in nav {
            for link in &group.links {
                if !link.url.starts_with("/docs/") {
                    continue;
                }
                let Some(page) = normalize_docs_page(&link.url) else {
                    continue;
                };
                if seen.insert(page.clone()) {
                    pages.push(DocsAiNavPage {
                        page,
                        link_title: link.title.clone(),
                        group_title: group.title.clone(),
                        is_guide: link.is_guide,
                    });
                }
            }
        }
        Self {
            pages,
            content,
            locales,
        }
    }

    fn read_copy(&self, page: &str, language: &str) -> Option<(String, &'static str)> {
        self.content.read_page(language, page)
    }
}

fn counts(terms: Vec<String>) -> HashMap<String, u32> {
    let mut found: HashMap<String, u32> = HashMap::new();
    for term in terms {
        *found.entry(term).or_insert(0) += 1;
    }
    found
}

/// The Glossary's other names, each with the term it opens (`glossaryOtherNames`): "Service Catalog
/// (Service)". A copy of the page that is not the English one's shape gives the English names.
pub(super) fn glossary_other_names(
    content: &DocsContentStore,
    markdown: &str,
) -> Vec<(String, GlossaryTerm)> {
    let Some((english, _)) = content.read_page(DEFAULT_DOCS_LANGUAGE, GLOSSARY_PAGE) else {
        return Vec::new();
    };
    let terms = parse_glossary(&english, markdown)
        .or_else(|| parse_glossary(&english, &english))
        .unwrap_or_default();
    terms
        .into_iter()
        .flat_map(|term| {
            term.also_called
                .clone()
                .into_iter()
                .map(move |name| (format!("{name} ({})", term.term), term.clone()))
        })
        .collect()
}

/// The Glossary's other names, each a section that opens its term by the term's English
/// anchor (`glossaryOtherNameSections`).
fn glossary_other_name_sections(
    source: &DocsAiSource,
    stemmer: &mut DocsStemmer,
    markdown: &str,
) -> Vec<DocsIndexSectionInput> {
    glossary_other_names(&source.content, markdown)
        .into_iter()
        .map(|(title, term)| {
            let words = stemmer.tokenize(&title);
            DocsIndexSectionInput {
                title,
                anchor: term.id,
                is_other_name: true,
                title_terms: words.iter().cloned().collect(),
                terms: counts(words),
                text: term.definition,
            }
        })
        .collect()
}

/// A language's index of the docs in `source` (`DocsAIReader.build`): every page the nav lists,
/// in `language` where it is translated and in English where not, its words read line by line.
pub fn build_docs_ai_index(source: &DocsAiSource, language: &str) -> DocsAiLanguageIndex {
    let mut stemmer = DocsStemmer::new(language);
    let mut builder = DocsIndexBuilder::new(language);
    for nav_page in &source.pages {
        let Some((markdown, copy_language)) = source.read_copy(&nav_page.page, language) else {
            continue;
        };
        let title = translate(
            &source.locales,
            language,
            &format!("navLinks.{}", nav_page.link_title),
        );
        let group = translate(
            &source.locales,
            language,
            &format!("navGroups.{}", nav_page.group_title),
        );
        let summary = summarize_docs_page(&markdown);
        let (first_line, body) = markdown.split_once('\n').unwrap_or((&markdown, ""));
        let (before, parts) = split_docs_body(body);
        // The body's words, each line read once: as its section's, its heading's or the
        // lines' before the first heading.
        let mut body_terms: HashMap<String, u32> = HashMap::new();
        let mut body_length: u32 = 0;
        let mut read_into_body = |stemmer: &mut DocsStemmer, text: &str| -> Vec<String> {
            let words = stemmer.tokenize(text);
            for word in &words {
                *body_terms.entry(word.clone()).or_insert(0) += 1;
            }
            body_length += words.len() as u32;
            words
        };
        read_into_body(&mut stemmer, &before);
        let mut sections: Vec<DocsIndexSectionInput> = Vec::with_capacity(parts.len());
        for part in &parts {
            read_into_body(&mut stemmer, &part.heading);
            let words = read_into_body(&mut stemmer, &part.body);
            sections.push(DocsIndexSectionInput {
                title: part.title.clone(),
                anchor: part.anchor.clone(),
                is_other_name: false,
                terms: counts(words),
                title_terms: stemmer.tokenize(&part.title).into_iter().collect(),
                text: plain_text_of_docs(&part.body),
            });
        }
        if nav_page.page == GLOSSARY_PAGE {
            sections.extend(glossary_other_name_sections(
                source,
                &mut stemmer,
                &markdown,
            ));
        }
        let headings = summary
            .headings
            .iter()
            .map(|heading| heading.text.as_str())
            .collect::<Vec<&str>>()
            .join(" ");
        builder.add_page(DocsIndexPageInput {
            page: nav_page.page.clone(),
            title_terms: stemmer
                .tokenize(&format!("{title} {first_line}"))
                .into_iter()
                .collect(),
            group_terms: stemmer.tokenize(&group).into_iter().collect(),
            summary_terms: stemmer.tokenize(&summary.description).into_iter().collect(),
            heading_terms: stemmer.tokenize(&headings).into_iter().collect(),
            title,
            group,
            summary: summary.description,
            language: copy_language.to_string(),
            is_guide: nav_page.is_guide,
            body_terms,
            body_length,
            sections,
        });
    }
    builder.build()
}

// ============================================================================
// Ranking (DocsAIReader.readQuestion, compoundsOf and rank)
// ============================================================================

/// The words `index` holds that two of a question's words make as one (`compoundsOf`):
/// Swedish "övervaka" and "webbplats" are "webbplatsövervakning"; Dutch "uit" and "nodig" are
/// "uitnodig".
pub fn compounds_of(index: &DocsAiLanguageIndex, words: &[String]) -> Vec<String> {
    let language = index.language.as_str();
    let particles = docs_search_separable_particles(language);
    let is_compounding = is_docs_search_compounding_language(language);
    if !is_compounding && particles.is_empty() {
        return Vec::new();
    }
    let parts = unique(
        words
            .iter()
            .filter(|word| {
                is_latin_script_word(word)
                    && (utf16_len(word) >= 3 || particles.contains(word.as_str()))
            })
            .cloned(),
    );
    let mut stemmer = DocsStemmer::new(language);
    let mut found: Vec<String> = Vec::new();
    for first in &parts {
        let first_stem = stemmer.stem(first);
        for second in &parts {
            if first == second {
                continue;
            }
            let joins: Vec<String> = if is_compounding {
                vec![
                    format!("{first}{second}"),
                    format!("{first}s{second}"),
                    format!("{first_stem}{second}"),
                    format!("{first_stem}s{second}"),
                ]
            } else if particles.contains(first.as_str()) && !particles.contains(second.as_str()) {
                vec![
                    format!("{first}{second}"),
                    format!("{first}{}", stemmer.stem(second)),
                ]
            } else {
                Vec::new()
            };
            for joined in joins {
                let term = stemmer.stem(&joined);
                if index.document_frequency(&term) > 0 && !found.contains(&term) {
                    found.push(term);
                }
            }
        }
    }
    found
}

/// The words of a question as `index` reads them (`readQuestion`): its words, a synonym that
/// is a word's start as the docs' most used word it starts, a word no page holds as the docs
/// word it spells with a wrong letter or two, and the compounds its words make.
pub fn read_question(index: &DocsAiLanguageIndex, query: &str) -> Vec<String> {
    let language = index.language.as_str();
    let synonyms = docs_search_synonyms(language);
    let mut word_starts: Vec<String> = Vec::new();
    for word in split_docs_words(query) {
        let Some(list) = synonyms.get(&fold_docs_search_word(&word)) else {
            continue;
        };
        for synonym in list.iter().filter(|synonym| synonym.is_word_start) {
            let start = fold_docs_search_word(&synonym.words);
            if index.vocabulary.has(&start) {
                word_starts.push(start);
            } else {
                word_starts.extend(
                    index
                        .vocabulary
                        .starting_with(&start, 1)
                        .into_iter()
                        .map(|found| found.term),
                );
            }
        }
    }
    let terms = tokenize_query_for_docs(query, language)
        .into_iter()
        .map(|term| {
            if index.document_frequency(&term) > 0 {
                return term;
            }
            index
                .vocabulary
                .near(&term, typo_allowance(&term), 1)
                .into_iter()
                .next()
                .map_or(term, |near| near.term)
        });
    let compounds = compounds_of(index, &split_question_words(query, language));
    unique(terms.chain(word_starts).chain(compounds))
}

/// The pages of `index` that answer `query` best, best first, each with the section that
/// matched best (`DocsAIReader.rank`); at most `limit`, one at least. A page that holds none of
/// the question's words is never one.
pub fn rank(index: &DocsAiLanguageIndex, query: &str, limit: usize) -> Vec<DocsAiSearchHit> {
    let query_terms = read_question(index, query);
    if query_terms.is_empty() {
        return Vec::new();
    }
    let asked_name = as_asked(query, &index.language);
    let page_count = index.pages.len() as f64;
    // How much a word's count in a page's body says (BM25).
    let body_weight = |count: u32, length: u32| -> f64 {
        if count == 0 {
            return 0.0;
        }
        let count = f64::from(count);
        let length_ratio = f64::from(length) / index.average_body_length.max(1.0);
        (2.0 * (count * 2.2)) / (count + 1.2 * (0.25 + 0.75 * length_ratio))
    };
    let runs: Vec<_> = query_terms.iter().map(|term| index.run_of(term)).collect();
    // How much each word says: little for one most pages hold.
    let weights: Vec<f64> = query_terms
        .iter()
        .map(|term| (1.0 + page_count / (1.0 + f64::from(index.document_frequency(term)))).ln())
        .collect();

    let mut scored: Vec<(f64, DocsAiSearchHit)> = Vec::new();
    for page in &index.pages {
        let mut name_score = 0.0;
        let mut score = 0.0;
        let mut matched: usize = 0;
        let mut named_words: usize = 0;
        for (run, weight) in runs.iter().zip(&weights) {
            let entry = index.page_entry(run, page.number).unwrap_or_default();
            let flag = |field: u8, points: f64| {
                if entry.fields & field != 0 {
                    points
                } else {
                    0.0
                }
            };
            let name_term_score = flag(IN_PAGE_TITLE, 6.0);
            let term_score = flag(IN_PAGE_HEADINGS, 3.0)
                + flag(IN_PAGE_SUMMARY, 2.0)
                + flag(IN_PAGE_GROUP, 2.0)
                + body_weight(entry.count, page.body_length);
            if name_term_score > 0.0 {
                named_words += 1;
            }
            if name_term_score + term_score > 0.0 {
                matched += 1;
                name_score += weight * name_term_score;
                score += weight * term_score;
            }
        }
        if matched == 0 {
            continue;
        }
        // A name counts for the share of it the question asks about.
        let name_as_asked = page
            .name_as_asked
            .get_or_init(|| as_asked(&page.title, &index.language));
        let name_words = name_as_asked
            .split(' ')
            .filter(|word| !word.is_empty())
            .count();
        name_score *= NAME_SHARE_FLOOR
            + (1.0 - NAME_SHARE_FLOOR) * (named_words as f64 / name_words.max(1) as f64).min(1.0);
        // A page that holds more of the question's words beats one that repeats one of them.
        score = name_score + score * (0.25 + 0.75 * (matched as f64 / query_terms.len() as f64));
        // A page named what is asked, and nothing more, beats one whose name says it and more.
        if !asked_name.is_empty() && *name_as_asked == asked_name {
            score *= EXACT_NAME_BOOST;
        }

        let mut best_section = None;
        let mut best_section_score = 0.0;
        for section in &page.sections {
            let mut section_score = 0.0;
            for (run, weight) in runs.iter().zip(&weights) {
                let entry = index.section_entry(run, section.number).unwrap_or_default();
                let title = if entry.fields & IN_SECTION_TITLE != 0 {
                    3.0
                } else {
                    0.0
                };
                section_score += weight * (title + (1.0 + f64::from(entry.count)).log2());
            }
            if section_score > best_section_score {
                best_section_score = section_score;
                best_section = Some(section);
            }
        }

        scored.push((
            score,
            DocsAiSearchHit {
                page: page.page.clone(),
                title: page.title.clone(),
                group: page.group.clone(),
                summary: page.summary.clone(),
                language: page.language.clone(),
                section: best_section.map(|section| DocsAiSection {
                    title: section.title.clone(),
                    anchor: section.anchor.clone(),
                }),
            },
        ));
    }
    scored.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| locale_compare(&a.1.page, &b.1.page))
    });
    scored
        .into_iter()
        .take(limit.max(1))
        .map(|(_, hit)| hit)
        .collect()
}

// ============================================================================
// The reader, and the indexes it keeps
// ============================================================================

/// Builds a language's index; an error is a build that failed, which the next search tries
/// again.
pub type DocsAiIndexBuilder =
    Arc<dyn Fn(&str) -> Result<DocsAiLanguageIndex, String> + Send + Sync + 'static>;
/// The time now, in milliseconds.
pub type DocsAiClock = Arc<dyn Fn() -> u64 + Send + Sync + 'static>;

fn system_clock() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

fn millis(duration: Duration) -> u64 {
    duration.as_millis() as u64
}

type BuildResult = Option<Result<Arc<DocsAiLanguageIndex>, String>>;

struct KeptIndex {
    index: Arc<DocsAiLanguageIndex>,
    // When it was built.
    at: u64,
    // When it was last searched.
    used_at: u64,
}

#[derive(Default)]
struct ReaderState {
    // In the order they were first built.
    kept: Vec<(String, KeptIndex)>,
    // The builds under way, by language, each with its number.
    building: HashMap<String, (u64, watch::Receiver<BuildResult>)>,
    builds: u64,
    // The check for indexes nobody searches, while any is kept: its number.
    idle_check: Option<u64>,
    idle_checks: u64,
}

#[derive(Clone)]
struct ReaderConfig {
    source: Option<Arc<DocsAiSource>>,
    builder: DocsAiIndexBuilder,
    clock: DocsAiClock,
    placeholders: Option<Arc<DocsPlaceholderContext>>,
}

struct ReaderShared {
    config: ReaderConfig,
    runtime_placeholders: OnceLock<DocsPlaceholderContext>,
    state: Mutex<ReaderState>,
}

/// The docs as Ask AI and the MCP server read them (`DocsAIReader`): it builds a language's
/// index the first time it is searched in - off the async runtime, once however many search
/// while it builds - and keeps it while people search in that language. An index older than
/// [`DOCS_INDEX_TTL`] still answers while the next one is built behind it, and one nobody has
/// searched in for [`DOCS_INDEX_IDLE`] is let go, looked for every [`DOCS_INDEX_IDLE_CHECK`]
/// while any is kept.
pub struct DocsAiReader {
    shared: Arc<ReaderShared>,
}

impl fmt::Debug for DocsAiReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DocsAiReader")
            .field(
                "pages",
                &self
                    .shared
                    .config
                    .source
                    .as_ref()
                    .map_or(0, |source| source.pages.len()),
            )
            .field("kept_languages", &self.kept_languages())
            .finish()
    }
}

impl DocsAiReader {
    fn from_config(config: ReaderConfig) -> Self {
        Self {
            shared: Arc::new(ReaderShared {
                config,
                runtime_placeholders: OnceLock::new(),
                state: Mutex::new(ReaderState::default()),
            }),
        }
    }

    /// A reader of the docs in `source`.
    pub fn new(source: DocsAiSource) -> Self {
        let source = Arc::new(source);
        let built_from = Arc::clone(&source);
        Self::from_config(ReaderConfig {
            source: Some(source),
            builder: Arc::new(move |language: &str| Ok(build_docs_ai_index(&built_from, language))),
            clock: Arc::new(system_clock),
            placeholders: None,
        })
    }

    /// A reader whose indexes `builder` builds, with no pages to read whole: to hold the
    /// keeping of indexes to account.
    #[cfg(any(test, feature = "testing"))]
    pub fn with_builder(builder: DocsAiIndexBuilder) -> Self {
        Self::from_config(ReaderConfig {
            source: None,
            builder,
            clock: Arc::new(system_clock),
            placeholders: None,
        })
    }

    /// The same reader on `clock` (milliseconds), with no index kept yet.
    #[cfg(any(test, feature = "testing"))]
    #[must_use]
    pub fn with_clock(self, clock: DocsAiClock) -> Self {
        let mut config = self.shared.config.clone();
        config.clock = clock;
        Self::from_config(config)
    }

    /// The same reader filling a page's placeholders from `placeholders`, rather than from
    /// this server's own ([`DocsPlaceholderContext::from_runtime`], read the first time a page
    /// is), with no index kept yet.
    #[cfg(any(test, feature = "testing"))]
    #[must_use]
    pub fn with_placeholders(self, placeholders: DocsPlaceholderContext) -> Self {
        let mut config = self.shared.config.clone();
        config.placeholders = Some(Arc::new(placeholders));
        Self::from_config(config)
    }

    /// The pages it reads.
    #[cfg(any(test, feature = "testing"))]
    pub fn pages(&self) -> &[DocsAiNavPage] {
        self.shared
            .config
            .source
            .as_ref()
            .map_or(&[], |source| source.pages.as_slice())
    }

    /// The pages of `language` (English for a language the docs do not have) that answer
    /// `query` best, at most `limit` and one at least (`DocsAIReader.search`).
    pub async fn search(
        &self,
        query: &str,
        language: &str,
        limit: usize,
    ) -> Result<Vec<DocsAiSearchHit>, String> {
        let index = self.index(language).await?;
        Ok(rank(&index, query, limit))
    }

    /// The page `page` names - a path such as "monitor/website-monitor", or its address - in
    /// `language` where it is translated and in English where not, its placeholders filled in
    /// (`DocsAIReader.readPage`); `None` for a page the nav does not list.
    pub async fn read_page(
        &self,
        page: &str,
        language: &str,
    ) -> Result<Option<DocsAiPage>, String> {
        let shared = Arc::clone(&self.shared);
        let page = page.to_string();
        let language = language.to_string();
        tokio::task::spawn_blocking(move || shared.read_page(&page, &language))
            .await
            .map_err(|error| format!("Reading the docs page stopped: {error}"))
    }

    /// `language`'s index (English's for a language the docs do not have), built the first
    /// time it is asked for (`DocsAIReader.getIndex`).
    pub async fn index(&self, language: &str) -> Result<Arc<DocsAiLanguageIndex>, String> {
        let resolved = resolve_language(language);
        let now = (self.shared.config.clock)();
        let pending = {
            let mut state = self.shared.state.lock();
            if let Some((_, kept)) = state.kept.iter_mut().find(|(kept, _)| kept == resolved) {
                kept.used_at = now;
                let index = Arc::clone(&kept.index);
                if now.saturating_sub(kept.at) >= millis(DOCS_INDEX_TTL) {
                    // The old index keeps answering; a build that fails is tried again later.
                    let _ = ReaderShared::build_once(&self.shared, &mut state, resolved);
                }
                return Ok(index);
            }
            ReaderShared::build_once(&self.shared, &mut state, resolved)
        };
        wait_for(pending).await
    }

    /// Lets go of every language's index nobody has searched in for [`DOCS_INDEX_IDLE`]
    /// (`releaseIdle`); the languages let go.
    pub fn release_idle(&self) -> Vec<String> {
        self.shared.release_idle()
    }

    /// The languages whose index is kept, in the order they were first built.
    pub fn kept_languages(&self) -> Vec<String> {
        self.shared
            .state
            .lock()
            .kept
            .iter()
            .map(|(language, _)| language.clone())
            .collect()
    }

    /// Whether it looks over its indexes for ones nobody searches (while any is kept).
    #[cfg(any(test, feature = "testing"))]
    pub fn is_checking_for_idle(&self) -> bool {
        self.shared.state.lock().idle_check.is_some()
    }

    /// Lets go of every index, and of the builds under way (`clearCache`).
    #[cfg(any(test, feature = "testing"))]
    pub fn clear_cache(&self) {
        let mut state = self.shared.state.lock();
        state.kept.clear();
        state.building.clear();
        state.idle_check = None;
    }

    /// Waits for the builds under way to end.
    pub async fn settled(&self) {
        loop {
            let pending: Vec<watch::Receiver<BuildResult>> = self
                .shared
                .state
                .lock()
                .building
                .values()
                .map(|(_, receiver)| receiver.clone())
                .collect();
            if pending.is_empty() {
                return;
            }
            for receiver in pending {
                let _ = wait_for(receiver).await;
            }
        }
    }
}

fn resolve_language(language: &str) -> &str {
    if is_supported_docs_language(language) {
        language
    } else {
        DEFAULT_DOCS_LANGUAGE
    }
}

async fn wait_for(
    mut pending: watch::Receiver<BuildResult>,
) -> Result<Arc<DocsAiLanguageIndex>, String> {
    match pending.wait_for(Option::is_some).await {
        Ok(result) => result
            .clone()
            .unwrap_or_else(|| Err("The docs index was not built.".to_string())),
        Err(_) => Err("The docs index was not built.".to_string()),
    }
}

impl ReaderShared {
    /// One build per language at a time, kept when it is done (`buildOnce`).
    fn build_once(
        shared: &Arc<ReaderShared>,
        state: &mut ReaderState,
        language: &str,
    ) -> watch::Receiver<BuildResult> {
        if let Some((_, pending)) = state.building.get(language) {
            return pending.clone();
        }
        state.builds += 1;
        let number = state.builds;
        let (sender, receiver) = watch::channel::<BuildResult>(None);
        state
            .building
            .insert(language.to_string(), (number, receiver.clone()));
        let builder = Arc::clone(&shared.config.builder);
        let built_for = language.to_string();
        let finish = {
            let shared = Arc::clone(shared);
            let language = language.to_string();
            move |result: Result<DocsAiLanguageIndex, String>| {
                let result = result.map(Arc::new);
                shared.keep(&language, number, &result);
                let _ = sender.send(Some(result));
            }
        };
        match tokio::runtime::Handle::try_current() {
            // Off the runtime's threads: a build reads every page of a language.
            Ok(runtime) => {
                runtime.spawn(async move {
                    let result = tokio::task::spawn_blocking(move || builder(&built_for))
                        .await
                        .unwrap_or_else(|error| {
                            Err(format!("Building the docs index stopped: {error}"))
                        });
                    finish(result);
                });
            }
            // Outside a runtime, on a thread of its own: never here, under the state's lock.
            Err(_) => {
                std::thread::spawn(move || finish(builder(&built_for)));
            }
        }
        receiver
    }

    /// Keeps a finished build's index, when it was built, and ends the build.
    fn keep(
        self: &Arc<Self>,
        language: &str,
        number: u64,
        result: &Result<Arc<DocsAiLanguageIndex>, String>,
    ) {
        let mut state = self.state.lock();
        if let Ok(index) = result {
            let now = (self.config.clock)();
            match state.kept.iter_mut().find(|(kept, _)| kept == language) {
                // The time of its last search stays: building it again is no search in it.
                Some((_, kept)) => {
                    kept.index = Arc::clone(index);
                    kept.at = now;
                }
                None => state.kept.push((
                    language.to_string(),
                    KeptIndex {
                        index: Arc::clone(index),
                        at: now,
                        used_at: now,
                    },
                )),
            }
            self.check_for_idle(&mut state);
        }
        if state
            .building
            .get(language)
            .is_some_and(|(building, _)| *building == number)
        {
            state.building.remove(language);
        }
    }

    /// Looks over the indexes kept every [`DOCS_INDEX_IDLE_CHECK`] while there are any
    /// (`checkForIdle`); the check holds the reader only weakly, so it never keeps one alive.
    fn check_for_idle(self: &Arc<Self>, state: &mut ReaderState) {
        if state.idle_check.is_some() {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        state.idle_checks += 1;
        let number = state.idle_checks;
        state.idle_check = Some(number);
        let reader: Weak<ReaderShared> = Arc::downgrade(self);
        runtime.spawn(async move {
            loop {
                tokio::time::sleep(DOCS_INDEX_IDLE_CHECK).await;
                let Some(shared) = reader.upgrade() else {
                    return;
                };
                if shared.state.lock().idle_check != Some(number) {
                    return;
                }
                shared.release_idle();
                if shared.state.lock().idle_check != Some(number) {
                    return;
                }
            }
        });
    }

    fn release_idle(&self) -> Vec<String> {
        let now = (self.config.clock)();
        let mut state = self.state.lock();
        let mut released: Vec<String> = Vec::new();
        state.kept.retain(|(language, kept)| {
            let idle = now.saturating_sub(kept.used_at) >= millis(DOCS_INDEX_IDLE);
            if idle {
                released.push(language.clone());
            }
            !idle
        });
        if state.kept.is_empty() {
            state.idle_check = None;
        }
        released
    }

    fn placeholders(&self) -> &DocsPlaceholderContext {
        match &self.config.placeholders {
            Some(placeholders) => placeholders,
            None => self
                .runtime_placeholders
                .get_or_init(DocsPlaceholderContext::from_runtime),
        }
    }

    fn read_page(&self, page: &str, language: &str) -> Option<DocsAiPage> {
        let source = self.config.source.as_ref()?;
        let page = normalize_docs_page(page)?;
        let nav_page = source.pages.iter().find(|nav_page| nav_page.page == page)?;
        let language = resolve_language(language);
        let (markdown, copy_language) = source.read_copy(&page, language)?;
        let body = markdown.split_once('\n').map_or("", |(_, body)| body);
        Some(DocsAiPage {
            title: translate(
                &source.locales,
                language,
                &format!("navLinks.{}", nav_page.link_title),
            ),
            group: translate(
                &source.locales,
                language,
                &format!("navGroups.{}", nav_page.group_title),
            ),
            language: copy_language.to_string(),
            markdown: self
                .placeholders()
                .render_placeholders_for_locale(body, source.locales.get(copy_language)),
            sections: summarize_docs_page(&markdown)
                .headings
                .into_iter()
                .map(|heading| DocsAiSection {
                    title: heading.text,
                    anchor: heading.anchor,
                })
                .collect(),
            page,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_identifiers_are_read_whole() {
        assert_eq!(
            extract_docs_code_identifiers(
                "Set OTEL_EXPORTER_OTLP_ENDPOINT and clickhouse.enabled, see https://a.b.com/x_y."
            ),
            vec!["otel_exporter_otlp_endpoint", "clickhouse.enabled"]
        );
        assert_eq!(
            extract_docs_code_identifiers("k8s.pod.name, logo.png, foo_bar_, a.b:c.d"),
            vec!["k8s.pod.name", "a.b"]
        );
        assert!(extract_docs_code_identifiers("no identifiers here").is_empty());
    }

    #[test]
    fn page_addresses_are_read_as_node_read_them() {
        for (value, page) in [
            ("monitor/website-monitor", Some("monitor/website-monitor")),
            (
                "/docs/de/monitor/website-monitor#ssl",
                Some("monitor/website-monitor"),
            ),
            (
                "https://oneuptime.com/docs/en/ai/mcp-server?x=1",
                Some("ai/mcp-server"),
            ),
            ("ai/mcp-server.md", Some("ai/mcp-server")),
            ("/introduction/which-one/", Some("introduction/which-one")),
            ("de", Some("de")),
            ("../etc/passwd", None),
            ("Monitor/Website", None),
            ("", None),
        ] {
            assert_eq!(normalize_docs_page(value).as_deref(), page, "{value}");
        }
    }

    #[test]
    fn stemmer_and_query_edge_cases_cover_empty_lang_and_non_compound() {
        assert!(compound_parts("monitoring", "en").is_empty());
        let tokens = tokenize_query_for_docs("how to set up 2fa", "");
        assert!(!tokens.is_empty());
        assert_eq!(resolve_language("xx-invalid"), DEFAULT_DOCS_LANGUAGE);

        // Exercise STEM_MEMO_LIMIT eviction in both stems and compounds caches.
        let mut stemmer = DocsStemmer::new("de");
        for i in 0..=STEM_MEMO_LIMIT {
            let w = format!("w{i}");
            let _ = stemmer.stem(&w);
            let _ = stemmer.compound_parts(&w);
        }
        assert!(stemmer.stems.len() <= 2);
        assert!(stemmer.compounds.len() <= 2);

        // Exercise build_once & check_for_idle outside a tokio runtime (std::thread::spawn path).
        let reader =
            DocsAiReader::with_builder(Arc::new(|_lang| Ok(DocsAiLanguageIndex::default())));
        let mut rx = {
            let mut state = reader.shared.state.lock();
            ReaderShared::build_once(&reader.shared, &mut state, "en")
        };
        for _ in 0..50 {
            if rx.borrow_and_update().is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(rx.borrow().is_some());
    }

    #[tokio::test]
    async fn wait_for_reports_error_when_builder_sender_drops() {
        let (tx, rx) = watch::channel::<BuildResult>(None);
        drop(tx);
        assert!(wait_for(rx).await.is_err());
    }
}
