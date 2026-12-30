//! The docs' search box, and the Docs group of the Dashboard's Search (Cmd/Ctrl+K): what
//! `/docs/search/<lang>.json?q=` answers (Node's `FeatureSet/Docs/Utils/DocsSearch.ts`, #6822).
//!
//! It ranks the index Ask AI's search reads ([`super::ai_reader`]), by the same words and the same
//! lists of a reader's other words ([`super::search_words`]), and forgives the way people type: a
//! word with a wrong letter or two ("escalaton"), the start of a word as it is being typed
//! ("kube"), a reader's word for what the docs call otherwise ("pager").
//!
//! Every word typed must be found in a result; a word nothing in the docs is like is set aside,
//! and when no result has them all, the ones with most of them are offered. A word a question is
//! phrased with is not looked for, and a question also gets the pages named for part of it, since
//! its verb is often one the page that answers it never says (#8334), or, where no page is, the
//! sections whose headings hold half its words (#8698). A page's title counts most, then a
//! section's heading, then what a section says; a word every page holds counts little; a guide goes
//! above a reference page for the same words; and one page offers at most three results.

use std::collections::{HashMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};

use super::ai_index::{
    docs_phrase_of, DocsAiLanguageIndex, DocsIndexEntry, DocsIndexedPage, DocsIndexedSection,
    DocsTermReader, IN_PAGE_GROUP, IN_PAGE_HEADINGS, IN_PAGE_SUMMARY, IN_PAGE_TITLE,
    IN_SECTION_TITLE,
};
use super::ai_markdown::{js_trim, summarize_docs_page};
use super::ai_reader::{
    compounds_of, cut_question_words, extract_docs_code_identifiers, glossary_other_names,
    split_docs_words, unique, DocsStemmer, GLOSSARY_PAGE,
};
use super::search_words::{
    docs_search_question_words, docs_search_separable_particles, docs_search_synonyms,
    fold_docs_search_word, has_unspaced_script, is_docs_search_asking_word, is_word_char,
    locale_compare, lower, typo_allowance, utf16_len, DocsVocabularyMatch,
};
use super::views::{localize_docs_url, translate};
use super::{
    is_js_space, js_prefix, DocsContentStore, DocsLocaleStrings, DocsNavGroup, DocsNavLink,
    DocsPlaceholderContext, DOCS_SEARCH_DEFAULT_LIMIT, DOCS_SEARCH_MAX_LIMIT,
    DOCS_SEARCH_QUERY_MAX_LENGTH, DOCS_SEARCH_RESULTS_PER_PAGE, DOCS_SEARCH_SNIPPET_LEAD,
    DOCS_SEARCH_SNIPPET_LENGTH,
};

// How much a word found in each place counts.
const PAGE_TITLE_WEIGHT: f64 = 10.0;
const SECTION_TITLE_WEIGHT: f64 = 8.0;
const SUMMARY_WEIGHT: f64 = 3.0;
const HEADINGS_WEIGHT: f64 = 3.0;
const GROUP_WEIGHT: f64 = 2.0;
/// The page's title, for a section of it: "website ssl" finds Website Monitor's SSL section.
const PAGE_TITLE_FOR_SECTION_WEIGHT: f64 = 2.0;
const SECTION_TEXT_WEIGHT: f64 = 3.0;
const PAGE_TEXT_WEIGHT: f64 = 1.5;

// How much each way of matching a typed word counts, against the word itself. A word with a
// synonym is a reader's word for the docs' one: "pager" means on-call, not "page" (which its stem
// shares), so the synonym counts in full and the word itself for a little.
const SYNONYM_WEIGHT: f64 = 1.0;
const WORD_START_SYNONYM_WEIGHT: f64 = 0.95;
const WORD_WITH_SYNONYM_WEIGHT: f64 = 0.3;
const HYPHEN_PARTS_WEIGHT: f64 = 0.6;
/// The start of a word no page holds as it is typed ("kube").
const WORD_START_WEIGHT: f64 = 0.7;
/// The start of a word pages hold already ("page" while "pages" is typed): a little.
const KNOWN_WORD_START_WEIGHT: f64 = 0.3;
const ONE_TYPO_WEIGHT: f64 = 0.75;
const TWO_TYPOS_WEIGHT: f64 = 0.5;

const GUIDE_BOOST: f64 = 1.4;
/// A section that says what was typed word for word, three words or more.
const PHRASE_BOOST: f64 = 3.0;
const PHRASE_LEAST_WORDS: usize = 3;
/// A page whose name is what was typed, word for word: it opens first.
const NAME_BOOST: f64 = 3.0;
/// What the name of a page named for part of a question counts for: the share of the question's
/// words the page holds, to this power. The rest counts for the share squared.
const QUESTION_NAME_SHARE_POWER: f64 = 0.5;
/// The least share of a question's words the heading of a section that answers it holds.
const QUESTION_HEADING_LEAST_SHARE: f64 = 0.5;
/// The least share of the words typed that a result holds.
const LEAST_SHARE: f64 = 0.5;
/// A question mark: Latin, full-width, Arabic script's, and Spanish's opening one.
const QUESTION_MARKS: [char; 4] = ['?', '？', '؟', '¿'];

// How many docs words one typed word may stand for, by its start or a typo.
const MOST_WORD_STARTS: usize = 12;
const MOST_TYPO_MATCHES: usize = 6;

/// A result of the search box.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocsSearchResult {
    /// The page's title, or the section's heading.
    pub title: String,
    /// Where it is, as the nav names it: the group, then the page for a section.
    pub r#where: String,
    /// The page in the reader's language, at the section for a section.
    pub url: String,
    /// A line of what it says, around the first word found.
    pub snippet: String,
    /// Whether it opens an h2 or h3 section.
    pub is_section: bool,
    /// Whether its page is a guide.
    pub is_guide: bool,
}

/// What `/docs/search/<lang>.json` answers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocsSearchAnswer {
    /// What was typed, trimmed.
    pub query: String,
    /// The results, best first.
    pub results: Vec<DocsSearchResult>,
    /// The words of the results' titles and lines that matched what was typed, as they are written
    /// there ("escalation" for "escalaton"): what the search box marks.
    pub words: Vec<String>,
}

/// A page of the docs' outline, `/docs/search-index/<lang>.json` (Node's
/// `FeatureSet/Docs/Utils/SearchIndex.ts`), under the short names tools read it by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocsSearchOutlineEntry {
    /// The page's title, as the nav shows it in the language.
    #[serde(rename = "t")]
    pub title: String,
    /// The page's group, as the nav shows it in the language.
    #[serde(rename = "c")]
    pub group: String,
    /// The page's address in the language.
    #[serde(rename = "u")]
    pub url: String,
    /// The page's first paragraph, cut to a line.
    #[serde(rename = "d")]
    pub summary: String,
    /// The page's h2 and h3 headings.
    #[serde(rename = "h")]
    pub headings: Vec<DocsSearchHeading>,
}

/// A heading of the docs' outline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocsSearchHeading {
    /// What it says, without Markdown.
    #[serde(rename = "t")]
    pub text: String,
    /// Its anchor on the page.
    #[serde(rename = "a")]
    pub anchor: String,
}

/// Link to a docs page referenced by a glossary term (`Glossary.ts:DocsGlossaryLink`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocsGlossaryLink {
    /// Link text as shown on the Glossary page.
    pub title: String,
    /// Localized docs URL.
    pub url: String,
}

/// Glossary entry returned by `/docs/glossary/:lang.json` (`Glossary.ts:DocsGlossaryEntry`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocsGlossaryEntry {
    /// Shared English anchor ID across all 17 locales.
    pub id: String,
    /// Localized term title.
    pub term: String,
    /// Localized heading anchor in this entry's language.
    #[serde(default)]
    pub anchor: String,
    /// Section (`##`) group heading in this entry's language.
    #[serde(default)]
    pub group: String,
    /// Definition text.
    pub definition: String,
    /// Alternate names (`Also called: ...`).
    #[serde(default)]
    pub also_called: Vec<String>,
    /// Docs pages covering this term.
    #[serde(default)]
    pub links: Vec<DocsGlossaryLink>,
    /// URL of this term on the localized Glossary page.
    #[serde(default)]
    pub url: String,
}

/// Glossary response payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocsGlossary {
    /// Language code.
    pub lang: String,
    /// Glossary terms with shared English anchor IDs.
    pub entries: Vec<DocsGlossaryEntry>,
}

/// One way a typed word is found: every one of `terms` in the same result.
#[derive(Debug, Clone, PartialEq)]
pub struct DocsQueryAlternative {
    /// The docs words.
    pub terms: Vec<String>,
    /// How much finding them counts, against the typed word itself.
    pub weight: f64,
}

/// A word that was typed, with the ways it may be found.
#[derive(Debug, Clone, PartialEq)]
pub struct DocsQueryWord {
    /// The word, as typed.
    pub typed: String,
    /// The ways it may be found: one at least.
    pub alternatives: Vec<DocsQueryAlternative>,
}

// ============================================================================
// What was typed, read (DocsSearch.readQuery)
// ============================================================================

fn add_alternative(alternatives: &mut Vec<DocsQueryAlternative>, terms: Vec<String>, weight: f64) {
    if terms.is_empty() {
        return;
    }
    match alternatives.iter_mut().find(|known| known.terms == terms) {
        Some(known) => known.weight = known.weight.max(weight),
        None => alternatives.push(DocsQueryAlternative { terms, weight }),
    }
}

/// Docs words a typed word may stand for, by its start or a typo, each counting for less the less
/// it is used than the most used of them (`addByUse`): half typed, "kube" more likely means
/// Kubernetes, on many pages, than kubectl, on a few, though kubectl is the rarer word.
fn add_by_use(
    alternatives: &mut Vec<DocsQueryAlternative>,
    matches: Vec<DocsVocabularyMatch>,
    weight_of: impl Fn(&DocsVocabularyMatch) -> f64,
) {
    let most_used = matches.iter().map(|found| found.pages).max().unwrap_or(1);
    let most_used = f64::from(most_used.max(1));
    for found in matches {
        let weight = weight_of(&found) * (0.5 + 0.5 * f64::from(found.pages) / most_used);
        add_alternative(alternatives, vec![found.term], weight);
    }
}

/// Reads the words that were typed as one language's index holds them.
struct QueryReader<'a> {
    index: &'a DocsAiLanguageIndex,
    stemmer: DocsStemmer,
}

impl QueryReader<'_> {
    /// The synonyms of a typed word, each as the docs words it stands for: a phrase as its words, a
    /// word start as the docs words it starts (`synonymAlternatives`).
    fn synonyms_of(&mut self, typed: &str) -> Vec<DocsQueryAlternative> {
        let mut alternatives = Vec::new();
        let vocabulary = &self.index.vocabulary;
        let synonyms = docs_search_synonyms(&self.index.language);
        for synonym in synonyms
            .get(&fold_docs_search_word(typed))
            .into_iter()
            .flatten()
        {
            if synonym.is_word_start {
                let start = fold_docs_search_word(&synonym.words);
                let started = vocabulary.starting_with(&start, MOST_WORD_STARTS);
                if vocabulary.has(&start) {
                    add_alternative(&mut alternatives, vec![start], WORD_START_SYNONYM_WEIGHT);
                }
                for found in started {
                    add_alternative(
                        &mut alternatives,
                        vec![found.term],
                        WORD_START_SYNONYM_WEIGHT,
                    );
                }
                continue;
            }
            let terms = unique(self.stemmer.tokenize(&synonym.words));
            if terms.iter().all(|term| vocabulary.has(term)) {
                add_alternative(&mut alternatives, terms, SYNONYM_WEIGHT);
            }
        }
        alternatives
    }

    /// Chinese and Japanese: each pair of characters of `pieces`, what `typed` is without its
    /// question words, is a word to find.
    fn read_unspaced(&mut self, typed: &str, pieces: &[String]) -> Vec<DocsQueryWord> {
        let mut synonyms = self.synonyms_of(typed);
        for piece in pieces.iter().filter(|piece| *piece != typed) {
            for synonym in self.synonyms_of(piece) {
                add_alternative(&mut synonyms, synonym.terms, synonym.weight);
            }
        }
        unique(self.stemmer.tokenize(&pieces.join(" ")))
            .into_iter()
            .map(|pair| {
                let mut alternatives = synonyms.clone();
                if self.index.vocabulary.has(&pair) {
                    add_alternative(&mut alternatives, vec![pair.clone()], 1.0);
                }
                DocsQueryWord {
                    typed: pair,
                    alternatives,
                }
            })
            .collect()
    }

    /// The ways to find a word written with spaces around it. `is_being_typed`: nothing was typed
    /// after it, so it may be the start of a word.
    fn read_word(&mut self, typed: &str, is_being_typed: bool) -> Vec<DocsQueryAlternative> {
        let mut alternatives = self.synonyms_of(typed);
        let vocabulary = &self.index.vocabulary;
        let tokens = self.stemmer.tokenize(typed);
        let parts: Vec<&str> = typed.split('-').filter(|part| !part.is_empty()).collect();
        if parts.len() >= 2 {
            // "on-call": the whole word joined, or else its parts in one place.
            let part_terms = unique(self.stemmer.tokenize(&parts.join(" ")));
            if let Some(joined) = tokens.last().filter(|joined| vocabulary.has(joined)) {
                add_alternative(&mut alternatives, vec![joined.clone()], 1.0);
            }
            if part_terms.iter().all(|term| vocabulary.has(term)) {
                add_alternative(&mut alternatives, part_terms, HYPHEN_PARTS_WEIGHT);
            }
            return alternatives;
        }
        let Some(term) = tokens.into_iter().next() else {
            // A word every question has ("how", "the"): nothing of its own to find.
            return alternatives;
        };
        let is_known = vocabulary.has(&term);
        if !alternatives.is_empty() {
            // A reader's word for a docs word: the docs word first, itself after.
            if is_known {
                add_alternative(&mut alternatives, vec![term], WORD_WITH_SYNONYM_WEIGHT);
            }
            return alternatives;
        }
        if is_known {
            add_alternative(&mut alternatives, vec![term.clone()], 1.0);
        }
        if is_being_typed || !is_known {
            let starts = unique([fold_docs_search_word(typed), term.clone()])
                .iter()
                .filter(|start| start.chars().nth(1).is_some())
                .flat_map(|start| vocabulary.starting_with(start, MOST_WORD_STARTS))
                .collect();
            // A word pages hold is meant as typed, unless a word it starts is on many more pages:
            // "kube" is a word of "kube-system", but who types it means Kubernetes.
            let own_pages = vocabulary.pages_holding(&term);
            add_by_use(&mut alternatives, starts, |found| {
                if !is_known || found.pages >= 3 * own_pages {
                    WORD_START_WEIGHT
                } else {
                    KNOWN_WORD_START_WEIGHT
                }
            });
        }
        if !is_known {
            let near = vocabulary.near(&term, typo_allowance(&term), MOST_TYPO_MATCHES);
            add_by_use(&mut alternatives, near, |found| {
                if found.distance == 1 {
                    ONE_TYPO_WEIGHT
                } else {
                    TWO_TYPOS_WEIGHT
                }
            });
        }
        alternatives
    }

    /// Two typed words found in the one word they make, where the language writes names that way
    /// ([`compounds_of`]): each of the two may be found in it, so a page named
    /// "Webbplatsövervakning" holds both "övervaka" and "webbplats" (`addCompounds`).
    fn add_compounds(&self, words: &mut [DocsQueryWord]) {
        for first in 0..words.len() {
            for second in 0..words.len() {
                if first == second {
                    continue;
                }
                let pair = [words[first].typed.clone(), words[second].typed.clone()];
                for compound in compounds_of(self.index, &pair) {
                    for word in [first, second] {
                        add_alternative(&mut words[word].alternatives, vec![compound.clone()], 1.0);
                    }
                }
            }
        }
    }

    /// The exact code identifiers that were typed (environment variables, dotted keys), beside
    /// their words (#11893): the page that defines one comes before pages that say its words.
    fn read_identifiers(&self, query: &str, is_typing: bool) -> Vec<DocsQueryWord> {
        let vocabulary = &self.index.vocabulary;
        unique(extract_docs_code_identifiers(query))
            .into_iter()
            .map(|identifier| {
                let mut alternatives = Vec::new();
                if vocabulary.has(&identifier) {
                    add_alternative(&mut alternatives, vec![identifier.clone()], 1.0);
                }
                if is_typing || alternatives.is_empty() {
                    let started = vocabulary.starting_with(&identifier, MOST_WORD_STARTS);
                    add_by_use(&mut alternatives, started, |_| WORD_START_WEIGHT);
                }
                DocsQueryWord {
                    typed: identifier,
                    alternatives,
                }
            })
            .filter(|word| !word.alternatives.is_empty())
            .collect()
    }
}

/// [`read_query`], for a query already compared with the docs' phrases.
fn words_to_find(index: &DocsAiLanguageIndex, query: &str, is_phrase: bool) -> Vec<DocsQueryWord> {
    let language = index.language.as_str();
    let is_typing = !query.ends_with(is_js_space);
    let question_words = docs_search_question_words(language);
    let mut reader = QueryReader {
        index,
        stemmer: DocsStemmer::new(language),
    };
    // Each typed word, and what of it is no question word.
    let typed_words: Vec<(String, Vec<String>)> = split_docs_words(query)
        .into_iter()
        .map(|typed| {
            let kept = if is_phrase {
                vec![typed.clone()]
            } else if question_words.contains(&fold_docs_search_word(&typed)) {
                Vec::new()
            } else {
                cut_question_words(&typed, language)
            };
            (typed, kept)
        })
        .collect();
    let is_only_question_words = typed_words.iter().all(|(_, kept)| kept.is_empty());
    let last = typed_words.len().saturating_sub(1);
    let mut words: Vec<DocsQueryWord> = Vec::new();
    for (position, (typed, mut kept)) in typed_words.into_iter().enumerate() {
        if is_only_question_words {
            kept = vec![typed.clone()];
        }
        if kept.is_empty() {
            continue;
        }
        if has_unspaced_script(&typed) {
            words.extend(reader.read_unspaced(&typed, &kept));
            continue;
        }
        let alternatives = reader.read_word(&typed, is_typing && position == last);
        if !alternatives.is_empty() {
            words.push(DocsQueryWord {
                typed,
                alternatives,
            });
        }
    }
    reader.add_compounds(&mut words);
    words.extend(reader.read_identifiers(query, is_typing));

    // A verb's first part written apart from it is found in the verb it joins, which its other
    // word now holds, and never alone (#8698); typed with nothing else, or in a phrase the docs
    // say, it is read as a word.
    let particles = docs_search_separable_particles(language);
    let is_particle =
        |word: &DocsQueryWord| particles.contains(fold_docs_search_word(&word.typed).as_str());
    if !is_phrase && !words.iter().all(is_particle) {
        words.retain(|word| !is_particle(word));
    }
    words
}

/// What was typed, as the words to find: each with the ways it may be found (`readQuery`).
///
/// The last word, while it is still being typed (no space after it), is also found by its start; a
/// word no page holds, by its start and by the docs words it spells with a wrong letter or two. A
/// word nothing in the docs is like is left out, and so is one a question is phrased with (#7874):
/// the German docs say "Sie" and "Ihre", so the pages that hold "ich" and "meine" are the ones that
/// quote a question. Typed with nothing else, or in a phrase a section says word for word, a
/// question word is read as any other.
#[cfg(any(test, feature = "testing"))]
pub fn read_query(index: &DocsAiLanguageIndex, query: &str) -> Vec<DocsQueryWord> {
    words_to_find(index, query, is_phrase_of_the_docs(index, query))
}

/// What was typed as a phrase, as [`rank`] compares it with what a section says: three words or
/// more, the last one whole once a space follows it.
fn phrase_of(query: &str) -> Option<String> {
    if split_docs_words(query).len() < PHRASE_LEAST_WORDS {
        return None;
    }
    let phrase = docs_phrase_of(query);
    if query.ends_with(is_js_space) {
        return Some(phrase);
    }
    Some(phrase.trim_end().to_string())
}

fn is_said_by_a_section(index: &DocsAiLanguageIndex, phrase: &str) -> bool {
    index
        .pages
        .iter()
        .flat_map(|page| &page.sections)
        .any(|section| section.phrase.contains(phrase))
}

/// Whether a section of `index` says what was typed word for word, three words or more
/// (`isPhraseOfTheDocs`).
#[cfg(any(test, feature = "testing"))]
pub fn is_phrase_of_the_docs(index: &DocsAiLanguageIndex, query: &str) -> bool {
    phrase_of(query).is_some_and(|phrase| is_said_by_a_section(index, &phrase))
}

/// Whether what was typed has a question mark, or a word `language` asks with.
fn asks(language: &str, query: &str) -> bool {
    query.contains(QUESTION_MARKS)
        || split_docs_words(query)
            .iter()
            .any(|word| is_docs_search_asking_word(word, language))
}

/// Whether what was typed asks a question rather than names keywords (`isQuestion`, #8334). A
/// phrase a section says word for word is the docs' own words, not a question, even with "when" in
/// it.
#[cfg(any(test, feature = "testing"))]
pub fn is_question(index: &DocsAiLanguageIndex, query: &str) -> bool {
    !is_phrase_of_the_docs(index, query) && asks(&index.language, query)
}

// ============================================================================
// Ranking (DocsSearch.rank)
// ============================================================================

/// One way a typed word may be found, with where each of its docs words is written and how much
/// each of them says: little for one most pages hold.
struct Way<'a> {
    words: Vec<(&'a str, DocsTermReader<'a>, f64)>,
    weight: f64,
}

impl<'a> Way<'a> {
    fn of(
        index: &'a DocsAiLanguageIndex,
        alternative: &'a DocsQueryAlternative,
        page_count: f64,
    ) -> Self {
        let words = alternative.terms.iter().map(|term| {
            let pages = f64::from(index.document_frequency(term));
            let says = (1.0 + page_count / (1.0 + pages)).ln();
            (term.as_str(), index.reader_of(term), says)
        });
        Self {
            words: words.collect(),
            weight: alternative.weight,
        }
    }
}

/// What a page or a section holds of what was typed (`UnitScore`).
#[derive(Default)]
struct Found<'a> {
    score: f64,
    /// The part of `score` its name holds: a page's title, a section's heading.
    named: f64,
    /// How many of the typed words its name holds.
    named_words: usize,
    /// How many of the typed words it holds.
    matched: usize,
    /// The docs words that were found.
    terms: Vec<&'a str>,
}

/// What a page or a section holds of what was typed: each word by the way that counts most.
fn find<'a>(
    words: &[Vec<Way<'a>>],
    weight_of: impl Fn(&DocsTermReader<'a>) -> f64,
    is_named: impl Fn(&DocsTermReader<'a>) -> bool,
) -> Found<'a> {
    let mut found = Found::default();
    for ways in words {
        let mut best = 0.0;
        let mut best_way = None;
        for way in ways {
            let mut total = 0.0;
            let holds_every_word = way.words.iter().all(|(_, reader, says)| {
                let weight = weight_of(reader);
                total += weight * says;
                weight > 0.0
            });
            let value = total / way.words.len() as f64 * way.weight;
            if holds_every_word && value > best {
                best = value;
                best_way = Some(way);
            }
        }
        let Some(way) = best_way else {
            continue;
        };
        found.matched += 1;
        found.score += best;
        if way.words.iter().all(|(_, reader, _)| is_named(reader)) {
            found.named += best;
            found.named_words += 1;
        }
        found
            .terms
            .extend(way.words.iter().map(|(term, _, _)| *term));
    }
    found
}

/// How much a word found on a page counts, by the best place the page holds it.
fn page_weight(entry: DocsIndexEntry) -> f64 {
    let count = f64::from(entry.count);
    [
        (IN_PAGE_TITLE, PAGE_TITLE_WEIGHT),
        (IN_PAGE_SUMMARY, SUMMARY_WEIGHT),
        (IN_PAGE_HEADINGS, HEADINGS_WEIGHT),
        (IN_PAGE_GROUP, GROUP_WEIGHT),
    ]
    .into_iter()
    .filter(|(place, _)| entry.fields & place != 0)
    .map(|(_, weight)| weight)
    .fold(PAGE_TEXT_WEIGHT * count / (count + 2.0), f64::max)
}

/// How much a word found in a section counts. In what the section says, for less the longer the
/// section is (BM25): a long one holds almost every word once, and a short one that holds it is
/// about it.
fn section_weight(section: &DocsIndexedSection, entry: DocsIndexEntry, average_length: f64) -> f64 {
    if entry.fields & IN_SECTION_TITLE != 0 {
        return SECTION_TITLE_WEIGHT;
    }
    let count = f64::from(entry.count);
    let length_ratio = f64::from(section.word_count) / average_length;
    if count > 0.0 {
        SECTION_TEXT_WEIGHT * count / (count + 1.5 * (0.25 + 0.75 * length_ratio))
    } else {
        0.0
    }
}

/// A page or a section that holds half of what was typed or more.
struct Unit<'a> {
    page: &'a DocsIndexedPage,
    section: Option<&'a DocsIndexedSection>,
    score: f64,
    terms: Vec<&'a str>,
    /// Its score as an answer to a question it holds part of: a page named for some of it, or a
    /// section whose heading holds half its words or more.
    asked: Option<f64>,
}

/// The pages and sections found so far.
struct Ranking<'a> {
    /// How many words were typed.
    words: usize,
    /// What was typed, where a section says it word for word.
    phrase: Option<String>,
    /// What was typed, as a page's name is compared with it.
    name: String,
    is_question: bool,
    /// What holds every word.
    complete: Vec<Unit<'a>>,
    /// What holds half of them or more.
    partial: Vec<Unit<'a>>,
}

/// A page's name, or what was typed, as the words it is written with: [`NAME_BOOST`] compares the
/// two.
fn name_of(text: &str) -> String {
    docs_phrase_of(text).trim().to_string()
}

impl<'a> Ranking<'a> {
    /// How much more a section counts that says what was typed word for word, and a page that is
    /// named so.
    fn boost(&self, page: &DocsIndexedPage, section: Option<&DocsIndexedSection>) -> f64 {
        match (section, &self.phrase) {
            (Some(section), Some(phrase)) if section.phrase.contains(phrase.as_str()) => {
                PHRASE_BOOST
            }
            (None, _) if !self.name.is_empty() && name_of(&page.title) == self.name => NAME_BOOST,
            _ => 1.0,
        }
    }

    /// Keeps a page or a section that holds half of the words or more.
    fn keep(
        &mut self,
        page: &'a DocsIndexedPage,
        section: Option<&'a DocsIndexedSection>,
        found: Found<'a>,
    ) {
        let guide = if page.is_guide { GUIDE_BOOST } else { 1.0 };
        let share = found.matched as f64 / self.words as f64;
        let mut unit = Unit {
            page,
            section,
            score: found.score * guide,
            terms: found.terms,
            asked: None,
        };
        if found.matched == self.words {
            unit.score *= self.boost(page, section);
            self.complete.push(unit);
        } else if share >= LEAST_SHARE {
            unit.score *= share * share;
            let answers = match section {
                None => found.named > 0.0,
                Some(_) => {
                    found.named_words as f64 / self.words as f64 >= QUESTION_HEADING_LEAST_SHARE
                }
            };
            if self.is_question && answers {
                let name = found.named * share.powf(QUESTION_NAME_SHARE_POWER);
                let rest = (found.score - found.named) * share * share;
                unit.asked = Some((name + rest) * guide);
            }
            self.partial.push(unit);
        }
    }

    /// The results, best first: those that hold every word, and beside them the pages named for
    /// part of a question, or, where no page is, the sections whose headings are; with none that
    /// holds every word, those that hold most of them.
    fn into_results(self) -> Vec<Unit<'a>> {
        let is_a_page_named = self
            .partial
            .iter()
            .any(|unit| unit.section.is_none() && unit.asked.is_some());
        let has_complete = !self.complete.is_empty();
        let mut units = self.complete;
        units.extend(self.partial.into_iter().filter_map(|mut unit| {
            let asked = unit
                .asked
                .filter(|_| unit.section.is_none() || !is_a_page_named);
            if let Some(score) = asked {
                unit.score = score;
            } else if has_complete {
                return None;
            }
            Some(unit)
        }));
        let anchor = |unit: &Unit<'a>| unit.section.map_or("", |section| section.anchor.as_str());
        units.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| locale_compare(&a.page.page, &b.page.page))
                .then_with(|| locale_compare(anchor(a), anchor(b)))
        });
        units
    }
}

/// The results for `query` in `index`, best first: pages and sections, each with its line of text
/// and the words in it to mark (`rank`); at most `limit`, one at least. `placeholders` fill in what
/// a line says in double braces, as the page does.
pub fn rank(
    index: &DocsAiLanguageIndex,
    query: &str,
    limit: Option<usize>,
    placeholders: &DocsPlaceholderContext,
) -> DocsSearchAnswer {
    let typed = js_prefix(query, DOCS_SEARCH_QUERY_MAX_LENGTH);
    let limit = limit
        .unwrap_or(DOCS_SEARCH_DEFAULT_LIMIT)
        .clamp(1, DOCS_SEARCH_MAX_LIMIT);
    let mut answer = DocsSearchAnswer {
        query: js_trim(typed).to_string(),
        ..DocsSearchAnswer::default()
    };
    let phrase = phrase_of(typed).filter(|phrase| is_said_by_a_section(index, phrase));
    let typed_words = words_to_find(index, typed, phrase.is_some());
    if typed_words.is_empty() {
        return answer;
    }
    let page_count = index.pages.len() as f64;
    let words: Vec<Vec<Way<'_>>> = typed_words
        .iter()
        .map(|word| {
            let way = |alternative| Way::of(index, alternative, page_count);
            word.alternatives.iter().map(way).collect()
        })
        .collect();
    let mut ranking = Ranking {
        words: words.len(),
        is_question: words.len() >= 2 && phrase.is_none() && asks(&index.language, typed),
        phrase,
        name: name_of(typed),
        complete: Vec::new(),
        partial: Vec::new(),
    };
    let average_length = index.average_section_length.max(1.0);
    for page in &index.pages {
        let is_in_title =
            |reader: &DocsTermReader<'_>| reader.page(page.number).fields & IN_PAGE_TITLE != 0;
        let found = find(
            &words,
            |reader| page_weight(reader.page(page.number)),
            is_in_title,
        );
        ranking.keep(page, None, found);
        for section in &page.sections {
            let found = find(
                &words,
                |reader| {
                    let entry = reader.section(section.number);
                    let weight = section_weight(section, entry, average_length);
                    if weight < PAGE_TITLE_FOR_SECTION_WEIGHT
                        && !section.is_other_name
                        && is_in_title(reader)
                    {
                        PAGE_TITLE_FOR_SECTION_WEIGHT
                    } else {
                        weight
                    }
                },
                |reader| reader.section(section.number).fields & IN_SECTION_TITLE != 0,
            );
            ranking.keep(page, Some(section), found);
        }
    }
    show(
        index,
        ranking.into_results(),
        limit,
        placeholders,
        &mut answer,
    );
    answer
}

/// Writes `units`, best first, into `answer`: at most `limit` of them, and three of one page.
fn show(
    index: &DocsAiLanguageIndex,
    units: Vec<Unit<'_>>,
    limit: usize,
    placeholders: &DocsPlaceholderContext,
    answer: &mut DocsSearchAnswer,
) {
    let language = index.language.as_str();
    let mut stemmer = DocsStemmer::new(language);
    let mut of_page: HashMap<u32, usize> = HashMap::new();
    let mut marked: HashSet<String> = HashSet::new();
    for unit in units {
        if answer.results.len() >= limit {
            break;
        }
        let shown = of_page.entry(unit.page.number).or_insert(0);
        if *shown >= DOCS_SEARCH_RESULTS_PER_PAGE {
            continue;
        }
        *shown += 1;

        let page_url = localize_docs_url(&format!("/docs/{}", unit.page.page), language);
        let (title, place, url, text) = match unit.section {
            Some(section) => (
                section.title.clone(),
                format!("{} › {}", unit.page.group, unit.page.title),
                format!("{page_url}#{}", section.anchor),
                Some(unit.page.text_of(section)).filter(|text| !text.is_empty()),
            ),
            None => (
                unit.page.title.clone(),
                unit.page.group.clone(),
                page_url,
                None,
            ),
        };
        let text = filled_in(text.as_deref().unwrap_or(&unit.page.summary), placeholders);
        let line = cut_line(&text, &unit.terms, &mut stemmer);
        let title_characters: Vec<char> = title.chars().collect();
        marked.extend(
            Hits::new(&title_characters, &unit.terms, &mut stemmer).map(|(_, word)| lower(&word)),
        );
        marked.extend(line.words);
        answer.results.push(DocsSearchResult {
            title,
            r#where: place,
            url,
            snippet: line.text,
            is_section: unit.section.is_some(),
            is_guide: unit.page.is_guide,
        });
    }
    answer.words = marked.into_iter().collect();
    answer.words.sort_by(|a, b| {
        utf16_len(b)
            .cmp(&utf16_len(a))
            .then_with(|| locale_compare(a, b))
    });
}

// ============================================================================
// A result's line of text (DocsSearch.snippetOf)
// ============================================================================

/// `text` with what its page fills in double braces: a version or an address in its place, and
/// nothing for a table or a list, which is no part of a line. Any other words in double braces are
/// the page's own.
fn filled_in(text: &str, placeholders: &DocsPlaceholderContext) -> String {
    let mut filled = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find("{{") {
        let Some(length) = rest[open..].find("}}") else {
            break;
        };
        let end = open + length + "}}".len();
        filled.push_str(&rest[..open]);
        let value = placeholders.render_placeholders(&rest[open..end]);
        // As it is, but for the ends of its lines: a flag begins with the space before it.
        if !value.trim().contains('\n') {
            filled.push_str(value.trim_matches('\n'));
        }
        rest = &rest[end..];
    }
    filled.push_str(rest);
    filled
}

/// The words of a text that were found, each with where it starts and as it is written (`hitsIn`):
/// each word of the text read as the index reads it, and each pair of characters of Chinese and
/// Japanese as itself.
struct Hits<'a> {
    text: &'a [char],
    at: usize,
    terms: &'a [&'a str],
    stemmer: &'a mut DocsStemmer,
    pairs: VecDeque<(usize, String)>,
}

impl<'a> Hits<'a> {
    fn new(text: &'a [char], terms: &'a [&'a str], stemmer: &'a mut DocsStemmer) -> Self {
        Self {
            text,
            at: 0,
            terms,
            stemmer,
            pairs: VecDeque::new(),
        }
    }

    /// The next word of the text, as it is written: a hyphenated word whole.
    fn next_word(&mut self) -> Option<(usize, String)> {
        let is_word_at = |at: usize| self.text.get(at).is_some_and(|&c| is_word_char(c));
        let from = (self.at..self.text.len()).find(|&at| is_word_at(at))?;
        let mut end = from;
        while is_word_at(end) || (self.text.get(end) == Some(&'-') && is_word_at(end + 1)) {
            end += 1;
        }
        self.at = end;
        Some((from, self.text[from..end].iter().collect()))
    }
}

impl Iterator for Hits<'_> {
    type Item = (usize, String);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(pair) = self.pairs.pop_front() {
                return Some(pair);
            }
            let (from, written) = self.next_word()?;
            if has_unspaced_script(&written) {
                let characters: Vec<char> = written.chars().collect();
                for (offset, pair) in characters.windows(2).enumerate() {
                    let pair: String = pair.iter().collect();
                    if self.terms.contains(&pair.as_str()) {
                        self.pairs.push_back((from + offset, pair));
                    }
                }
                continue;
            }
            let words = self.stemmer.tokenize(&written);
            if words.iter().any(|word| self.terms.contains(&word.as_str())) {
                return Some((from, written));
            }
        }
    }
}

/// A line of a text around the first word found in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocsSnippet {
    /// The line, cut at words, with an ellipsis where it was cut.
    pub text: String,
    /// The words found in it, as they are written, in lower case.
    pub words: Vec<String>,
}

/// A line of `text` around the first word of `terms` it holds, or its start when it holds none
/// (`snippetOf`).
#[cfg(any(test, feature = "testing"))]
pub fn snippet_of(text: &str, terms: &[&str], language: &str) -> DocsSnippet {
    cut_line(text, terms, &mut DocsStemmer::new(language))
}

fn cut_line(text: &str, terms: &[&str], stemmer: &mut DocsStemmer) -> DocsSnippet {
    let characters: Vec<char> = text.chars().collect();
    let mut hits = Hits::new(&characters, terms, stemmer).peekable();
    let first = hits.peek().map_or(0, |(at, _)| *at);
    let mut start = first.saturating_sub(DOCS_SEARCH_SNIPPET_LEAD);
    if start > 0 {
        let space = characters[start..first].iter().position(|&c| c == ' ');
        start += space.map_or(0, |space| space + 1);
    }
    let mut end = (start + DOCS_SEARCH_SNIPPET_LENGTH).min(characters.len());
    if end < characters.len() {
        let space = characters[..=end].iter().rposition(|&c| c == ' ');
        end = space.filter(|&space| space > first).unwrap_or(end);
    }
    let words = unique(
        hits.take_while(|(at, _)| *at < end)
            .map(|(_, word)| lower(&word)),
    );
    let line: String = characters[start..end].iter().collect();
    DocsSnippet {
        text: format!(
            "{}{}{}",
            if start > 0 { "…" } else { "" },
            js_trim(&line),
            if end < characters.len() { "…" } else { "" },
        ),
        words,
    }
}

// ============================================================================
// The docs' outline (SearchIndex.ts)
// ============================================================================

/// The docs' outline in `lang` (`DocsSearchIndex.build`): every link of the nav with its title, its
/// group and its address, and, for a page of the docs, its first paragraph and its headings. The
/// Glossary's other names are headings of its page that open the term: "Service Catalog (Service)".
pub(super) fn outline(
    nav: &[DocsNavGroup],
    content: &DocsContentStore,
    locales: &HashMap<String, DocsLocaleStrings>,
    lang: &str,
) -> Vec<DocsSearchOutlineEntry> {
    let entry = |group: &DocsNavGroup, link: &DocsNavLink| {
        let markdown = link
            .page_key()
            .and_then(|page| content.read_page(lang, page))
            .map(|(markdown, _)| markdown);
        let summary = markdown
            .as_deref()
            .map(summarize_docs_page)
            .unwrap_or_default();
        let mut headings: Vec<DocsSearchHeading> = summary
            .headings
            .into_iter()
            .map(|heading| DocsSearchHeading {
                text: heading.text,
                anchor: heading.anchor,
            })
            .collect();
        if link.page_key() == Some(GLOSSARY_PAGE) {
            let names = glossary_other_names(content, markdown.as_deref().unwrap_or_default());
            headings.extend(names.into_iter().map(|(text, term)| DocsSearchHeading {
                text,
                anchor: term.id,
            }));
        }
        DocsSearchOutlineEntry {
            title: translate(locales, lang, &format!("navLinks.{}", link.title)),
            group: translate(locales, lang, &format!("navGroups.{}", group.title)),
            url: localize_docs_url(&link.url, lang),
            summary: summary.description,
            headings,
        }
    };
    nav.iter()
        .flat_map(|group| group.links.iter().map(move |link| (group, link)))
        .map(|(group, link)| entry(group, link))
        .collect()
}
