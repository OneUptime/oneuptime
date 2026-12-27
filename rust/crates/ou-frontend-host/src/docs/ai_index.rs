//! A docs language's index, as the docs reader ranks pages from it (Node's
//! `FeatureSet/Docs/Utils/DocsIndex.ts`, #8818).
//!
//! Every word the index holds is one entry of one sorted list ([`DocsVocabulary`]), its number
//! in the index is its place in that list, and where it is written is a run of entries: for
//! each word, the pages that hold it - how many times each page's body says it, and whether
//! its title, its nav group, its summary or its headings do - and then the sections that hold
//! it, the same way. A search reads the runs of the few words it looks for.
//!
//! What a section says is read only for the line the docs' search box shows under a result
//! ([`DocsIndexedPage::text_of`]): each page keeps its sections' text deflated. The section as a
//! phrase is compared with it ([`docs_phrase_of`]), which the box reads through for three words
//! or more, is kept as it is.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::ops::Range;
use std::sync::OnceLock;

use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use flate2::Compression;

use super::search_words::{is_word_char, lower, nfkc, DocsVocabulary};

/// The page's title holds the word (a bit of a page's entry).
pub const IN_PAGE_TITLE: u8 = 1;
/// The page's nav group holds the word.
pub const IN_PAGE_GROUP: u8 = 2;
/// The page's summary holds the word.
pub const IN_PAGE_SUMMARY: u8 = 4;
/// The page's h2 and h3 headings hold the word.
pub const IN_PAGE_HEADINGS: u8 = 8;
/// The section's heading holds the word (the bit of a section's entry).
pub const IN_SECTION_TITLE: u8 = 1;

/// Text as a phrase is compared with it (`docsPhraseOf`): lower case, one space between words
/// and one at each end, so " a phrase " is found only where its words are whole.
pub(crate) fn docs_phrase_of(text: &str) -> String {
    let words = lower(&nfkc(text));
    let mut phrase = String::with_capacity(words.len() + 2);
    phrase.push(' ');
    for word in words
        .split(|c| !is_word_char(c))
        .filter(|word| !word.is_empty())
    {
        phrase.push_str(word);
        phrase.push(' ');
    }
    phrase
}

/// A section as [`DocsIndexBuilder`] is handed it: its words already read
/// (`DocsIndexSectionInput`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocsIndexSectionInput {
    /// Its heading, as the page writes it.
    pub title: String,
    /// Its anchor on the page.
    pub anchor: String,
    /// A name the Glossary gives a term besides its own, as a section that opens the term.
    pub is_other_name: bool,
    /// The words of what it says, with how many times each is written.
    pub terms: HashMap<String, u32>,
    /// The words of its heading.
    pub title_terms: HashSet<String>,
    /// What it says, as plain text.
    pub text: String,
}

/// A page as [`DocsIndexBuilder`] is handed it: its words already read (`DocsIndexPageInput`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocsIndexPageInput {
    /// Its address under `/docs/<lang>/`.
    pub page: String,
    /// Its title, in the index's language.
    pub title: String,
    /// Its nav group, in the index's language.
    pub group: String,
    /// Its first paragraph.
    pub summary: String,
    /// The language of the copy read: the index's, or English for a page not translated yet.
    pub language: String,
    /// A guide (`NavLink.isGuide`).
    pub is_guide: bool,
    /// The words of its title (and its first line).
    pub title_terms: HashSet<String>,
    /// The words of its nav group.
    pub group_terms: HashSet<String>,
    /// The words of its summary.
    pub summary_terms: HashSet<String>,
    /// The words of its h2 and h3 headings.
    pub heading_terms: HashSet<String>,
    /// The words of its body, with how many times each is written.
    pub body_terms: HashMap<String, u32>,
    /// How many words its body holds.
    pub body_length: u32,
    /// Its sections, in order.
    pub sections: Vec<DocsIndexSectionInput>,
}

/// A section of an indexed page (`AIDocsIndexedSection`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocsIndexedSection {
    /// Its place among the index's sections, counted page by page.
    pub number: u32,
    /// Its heading.
    pub title: String,
    /// Its anchor on the page.
    pub anchor: String,
    /// How many words its text holds.
    pub word_count: u32,
    /// A Glossary term's other name.
    pub is_other_name: bool,
    /// Its heading and what it says, as a phrase is compared with them.
    pub phrase: Box<str>,
    /// Where what it says is in its page's text.
    text: Range<usize>,
}

/// What a page's sections say, one after another.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PageText {
    /// Deflated: a third of its size.
    Deflated(Box<[u8]>),
    /// As it is, should it not deflate.
    Plain(Box<str>),
}

impl PageText {
    fn of(text: String) -> Self {
        let mut deflater = DeflateEncoder::new(Vec::new(), Compression::fast());
        let written = deflater.write_all(text.as_bytes());
        match written.and_then(|()| deflater.finish()) {
            Ok(deflated) => Self::Deflated(deflated.into_boxed_slice()),
            Err(_) => Self::Plain(text.into_boxed_str()),
        }
    }

    fn read(&self) -> String {
        match self {
            Self::Deflated(deflated) => {
                let mut text = String::new();
                if let Err(error) = DeflateDecoder::new(&**deflated).read_to_string(&mut text) {
                    tracing::error!(%error, "a docs page's text was not read from its index");
                }
                text
            }
            Self::Plain(text) => text.to_string(),
        }
    }
}

/// An indexed page (`AIDocsIndexedPage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocsIndexedPage {
    /// Its place among the index's pages.
    pub number: u32,
    /// Its address under `/docs/<lang>/`.
    pub page: String,
    /// Its title.
    pub title: String,
    /// Its nav group.
    pub group: String,
    /// Its first paragraph.
    pub summary: String,
    /// The language of the copy read.
    pub language: String,
    /// How many words its body holds.
    pub body_length: u32,
    /// Its sections.
    pub sections: Vec<DocsIndexedSection>,
    /// A guide.
    pub is_guide: bool,
    /// Its title as a question that asks for it reads, worked out the first time a search
    /// needs it (`nameAsAsked`).
    pub(crate) name_as_asked: OnceLock<String>,
    text: PageText,
}

impl DocsIndexedPage {
    /// What `section`, one of the page's own, says, as plain text.
    pub fn text_of(&self, section: &DocsIndexedSection) -> String {
        self.text
            .read()
            .get(section.text.clone())
            .unwrap_or_default()
            .to_string()
    }
}

/// One word's entry for a page or a section: how many times it is written there, and where
/// else it is (the `IN_*` bits).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DocsIndexEntry {
    /// How many times the body (or the section's text) says it.
    pub count: u32,
    /// The `IN_PAGE_*` (or `IN_SECTION_TITLE`) bits.
    pub fields: u8,
}

/// Where one word's entries are (`DocsTermRun`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DocsTermRun {
    page_from: usize,
    page_to: usize,
    section_from: usize,
    section_to: usize,
}

/// Reads one word's entries (`DocsTermReader`) for whoever asks about every page and section of the
/// index, in their order: each entry is passed once.
#[derive(Debug, Clone)]
pub(crate) struct DocsTermReader<'a> {
    pages: EntryRun<'a>,
    sections: EntryRun<'a>,
}

impl DocsTermReader<'_> {
    /// The word's entry for page `page`: none of its places, and no count, for a page without it.
    pub(crate) fn page(&self, page: u32) -> DocsIndexEntry {
        self.pages.entry(page)
    }

    /// The word's entry for section `section`, as [`Self::page`] reads a page's.
    pub(crate) fn section(&self, section: u32) -> DocsIndexEntry {
        self.sections.entry(section)
    }
}

/// A run of entries, by the number of the page or section each is for, and the place reached.
#[derive(Debug, Clone)]
struct EntryRun<'a> {
    numbers: &'a [u32],
    entries: &'a [DocsIndexEntry],
    at: Cell<usize>,
}

impl EntryRun<'_> {
    fn entry(&self, number: u32) -> DocsIndexEntry {
        let mut at = self.at.get();
        while self
            .numbers
            .get(at)
            .is_some_and(|&reached| reached < number)
        {
            at += 1;
        }
        self.at.set(at);
        if self.numbers.get(at) == Some(&number) {
            self.entries.get(at).copied().unwrap_or_default()
        } else {
            DocsIndexEntry::default()
        }
    }
}

/// A docs language's index (`AIDocsLanguageIndex`).
#[derive(Debug, Clone, Default)]
pub struct DocsAiLanguageIndex {
    /// The language it was built for.
    pub language: String,
    /// Its pages, in the nav's order.
    pub pages: Vec<DocsIndexedPage>,
    /// How many words a page's body holds, on average.
    pub average_body_length: f64,
    /// How many words a section's text holds, on average.
    pub average_section_length: f64,
    /// Every word, with how many pages hold it.
    pub vocabulary: DocsVocabulary,
    page_start: Vec<u32>,
    page_of: Vec<u32>,
    page_entry_of: Vec<DocsIndexEntry>,
    section_start: Vec<u32>,
    section_of: Vec<u32>,
    section_entry_of: Vec<DocsIndexEntry>,
}

impl DocsAiLanguageIndex {
    /// How many pages hold `term` (`documentFrequency`): in their title, headings, summary,
    /// body, or one of the Glossary's other names - not their nav group.
    pub fn document_frequency(&self, term: &str) -> u32 {
        self.vocabulary.pages_holding(term)
    }

    /// Where `term`'s entries are; none for a word no page or section holds.
    pub fn run_of(&self, term: &str) -> DocsTermRun {
        let Some(place) = self.vocabulary.position_of(term) else {
            return DocsTermRun::default();
        };
        let at = |starts: &[u32], place: usize| starts.get(place).copied().unwrap_or(0) as usize;
        DocsTermRun {
            page_from: at(&self.page_start, place),
            page_to: at(&self.page_start, place + 1),
            section_from: at(&self.section_start, place),
            section_to: at(&self.section_start, place + 1),
        }
    }

    /// Reads `term`'s entries page by page and section by section, in the index's order.
    pub(crate) fn reader_of(&self, term: &str) -> DocsTermReader<'_> {
        fn run_of<'a>(
            numbers: &'a [u32],
            entries: &'a [DocsIndexEntry],
            run: Range<usize>,
        ) -> EntryRun<'a> {
            EntryRun {
                numbers: numbers.get(run.clone()).unwrap_or_default(),
                entries: entries.get(run).unwrap_or_default(),
                at: Cell::new(0),
            }
        }
        let run = self.run_of(term);
        DocsTermReader {
            pages: run_of(
                &self.page_of,
                &self.page_entry_of,
                run.page_from..run.page_to,
            ),
            sections: run_of(
                &self.section_of,
                &self.section_entry_of,
                run.section_from..run.section_to,
            ),
        }
    }

    /// The entry of the word of `run` for page `page`.
    pub fn page_entry(&self, run: &DocsTermRun, page: u32) -> Option<DocsIndexEntry> {
        let numbers = self.page_of.get(run.page_from..run.page_to)?;
        let at = numbers.binary_search(&page).ok()?;
        self.page_entry_of.get(run.page_from + at).copied()
    }

    /// The entry of the word of `run` for section `section`.
    pub fn section_entry(&self, run: &DocsTermRun, section: u32) -> Option<DocsIndexEntry> {
        let numbers = self.section_of.get(run.section_from..run.section_to)?;
        let at = numbers.binary_search(&section).ok()?;
        self.section_entry_of.get(run.section_from + at).copied()
    }

    /// How many times page `page`'s body says `term`, when it does (`bodyTerms.get`).
    #[cfg(any(test, feature = "testing"))]
    pub fn body_count(&self, term: &str, page: u32) -> Option<u32> {
        self.page_entry(&self.run_of(term), page)
            .map(|entry| entry.count)
            .filter(|count| *count > 0)
    }

    /// Whether page `page` holds `term` where `field` says (`titleTerms.has` and the rest).
    #[cfg(any(test, feature = "testing"))]
    pub fn page_holds(&self, term: &str, page: u32, field: u8) -> bool {
        self.page_entry(&self.run_of(term), page)
            .is_some_and(|entry| entry.fields & field != 0)
    }

    /// How many times section `section`'s text says `term`, when it does (`terms.get`).
    #[cfg(any(test, feature = "testing"))]
    pub fn section_count(&self, term: &str, section: u32) -> Option<u32> {
        self.section_entry(&self.run_of(term), section)
            .map(|entry| entry.count)
            .filter(|count| *count > 0)
    }

    /// Whether section `section`'s heading holds `term` (`titleTerms.has`).
    #[cfg(any(test, feature = "testing"))]
    pub fn section_title_holds(&self, term: &str, section: u32) -> bool {
        self.section_entry(&self.run_of(term), section)
            .is_some_and(|entry| entry.fields & IN_SECTION_TITLE != 0)
    }

    /// How many entries it holds, pages' and sections'.
    #[cfg(any(test, feature = "testing"))]
    pub fn entry_count(&self) -> usize {
        self.page_of.len() + self.section_of.len()
    }
}

/// Builds a language's index from its pages, one page at a time (`DocsIndexBuilder`): each
/// page's words become entries as it is added, numbered by when the word was first met; once
/// every page is in, the words are sorted and each entry is laid out under its word's place.
#[derive(Debug, Default)]
pub struct DocsIndexBuilder {
    language: String,
    pages: Vec<DocsIndexedPage>,
    section_count: u32,
    body_lengths: u64,
    section_lengths: u64,
    met: HashMap<String, u32>,
    words: Vec<String>,
    pages_holding: Vec<u32>,
    // (word met, page, entry)
    page_entries: Vec<(u32, u32, DocsIndexEntry)>,
    section_entries: Vec<(u32, u32, DocsIndexEntry)>,
}

impl DocsIndexBuilder {
    /// A builder of `language`'s index.
    pub fn new(language: &str) -> Self {
        Self {
            language: language.to_string(),
            ..Self::default()
        }
    }

    fn meet(&mut self, term: &str) -> u32 {
        if let Some(&met) = self.met.get(term) {
            return met;
        }
        let met = self.words.len() as u32;
        self.met.insert(term.to_string(), met);
        self.words.push(term.to_string());
        self.pages_holding.push(0);
        met
    }

    /// Adds a page, its sections after the pages' before it.
    pub fn add_page(&mut self, input: DocsIndexPageInput) {
        let number = self.pages.len() as u32;
        let mut fields: HashMap<&str, u8> = HashMap::new();
        for (terms, field) in [
            (&input.title_terms, IN_PAGE_TITLE),
            (&input.group_terms, IN_PAGE_GROUP),
            (&input.summary_terms, IN_PAGE_SUMMARY),
            (&input.heading_terms, IN_PAGE_HEADINGS),
        ] {
            for term in terms {
                *fields.entry(term.as_str()).or_insert(0) |= field;
            }
        }
        for term in input.body_terms.keys() {
            fields.entry(term.as_str()).or_insert(0);
        }
        let mut entries: Vec<(String, DocsIndexEntry)> = fields
            .into_iter()
            .map(|(term, fields)| {
                let count = input.body_terms.get(term).copied().unwrap_or(0);
                (term.to_string(), DocsIndexEntry { count, fields })
            })
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        for (term, entry) in entries {
            let met = self.meet(&term);
            self.page_entries.push((met, number, entry));
        }

        // The pages that hold a word: its title, headings, summary or body, or one of the
        // Glossary's other names on it - not its nav group, which it shares with its group.
        let mut held: HashSet<&str> = HashSet::new();
        held.extend(input.title_terms.iter().map(String::as_str));
        held.extend(input.heading_terms.iter().map(String::as_str));
        held.extend(input.summary_terms.iter().map(String::as_str));
        held.extend(input.body_terms.keys().map(String::as_str));
        for section in input
            .sections
            .iter()
            .filter(|section| section.is_other_name)
        {
            held.extend(section.title_terms.iter().map(String::as_str));
        }
        let mut held: Vec<String> = held.into_iter().map(str::to_string).collect();
        held.sort();
        for term in held {
            let met = self.meet(&term) as usize;
            if let Some(pages) = self.pages_holding.get_mut(met) {
                *pages += 1;
            }
        }

        let mut text = String::new();
        let sections: Vec<DocsIndexedSection> = input
            .sections
            .iter()
            .map(|section| self.add_section(section, &mut text))
            .collect();
        self.body_lengths += u64::from(input.body_length);
        self.pages.push(DocsIndexedPage {
            number,
            page: input.page,
            title: input.title,
            group: input.group,
            summary: input.summary,
            language: input.language,
            body_length: input.body_length,
            sections,
            is_guide: input.is_guide,
            name_as_asked: OnceLock::new(),
            text: PageText::of(text),
        });
    }

    /// Adds a section, and what it says to `page_text`.
    fn add_section(
        &mut self,
        section: &DocsIndexSectionInput,
        page_text: &mut String,
    ) -> DocsIndexedSection {
        let number = self.section_count;
        self.section_count += 1;
        let mut fields: HashMap<&str, u8> = HashMap::new();
        let mut word_count: u32 = 0;
        for term in &section.title_terms {
            fields.insert(term.as_str(), IN_SECTION_TITLE);
        }
        for (term, count) in &section.terms {
            word_count += count;
            fields.entry(term.as_str()).or_insert(0);
        }
        let mut entries: Vec<(&str, u8)> = fields.into_iter().collect();
        entries.sort_by(|a, b| a.0.cmp(b.0));
        for (term, fields) in entries {
            let count = section.terms.get(term).copied().unwrap_or(0);
            let met = self.meet(term);
            self.section_entries
                .push((met, number, DocsIndexEntry { count, fields }));
        }
        self.section_lengths += u64::from(word_count);
        let text_from = page_text.len();
        page_text.push_str(&section.text);
        DocsIndexedSection {
            number,
            title: section.title.clone(),
            anchor: section.anchor.clone(),
            word_count,
            is_other_name: section.is_other_name,
            phrase: docs_phrase_of(&format!("{} {}", section.title, section.text)).into_boxed_str(),
            text: text_from..page_text.len(),
        }
    }

    /// Each entry under its word's place, the places in order, and where each word's run starts.
    fn lay_out(
        entries: Vec<(u32, u32, DocsIndexEntry)>,
        place_of: &[u32],
        words: usize,
    ) -> (Vec<u32>, Vec<u32>, Vec<DocsIndexEntry>) {
        let mut start: Vec<u32> = vec![0; words + 1];
        for (met, _, _) in &entries {
            if let Some(&place) = place_of.get(*met as usize) {
                start[place as usize + 1] += 1;
            }
        }
        for place in 0..words {
            start[place + 1] += start[place];
        }
        let mut next: Vec<u32> = start.clone();
        let mut of: Vec<u32> = vec![0; entries.len()];
        let mut entry_of: Vec<DocsIndexEntry> = vec![DocsIndexEntry::default(); entries.len()];
        for (met, number, entry) in entries {
            let Some(&place) = place_of.get(met as usize) else {
                continue;
            };
            let at = next[place as usize] as usize;
            next[place as usize] += 1;
            if let (Some(slot), Some(entry_slot)) = (of.get_mut(at), entry_of.get_mut(at)) {
                *slot = number;
                *entry_slot = entry;
            }
        }
        (start, of, entry_of)
    }

    /// The index.
    pub fn build(self) -> DocsAiLanguageIndex {
        let mut order: Vec<u32> = (0..self.words.len() as u32).collect();
        order.sort_by(|a, b| self.words[*a as usize].cmp(&self.words[*b as usize]));
        let mut place_of: Vec<u32> = vec![0; self.words.len()];
        let mut sorted: Vec<Box<str>> = Vec::with_capacity(self.words.len());
        let mut page_counts: Vec<u32> = Vec::with_capacity(self.words.len());
        let mut words: Vec<Option<String>> = self.words.into_iter().map(Some).collect();
        for (place, &met) in order.iter().enumerate() {
            place_of[met as usize] = place as u32;
            sorted.push(
                words[met as usize]
                    .take()
                    .unwrap_or_default()
                    .into_boxed_str(),
            );
            page_counts.push(self.pages_holding.get(met as usize).copied().unwrap_or(0));
        }
        let word_count = sorted.len();
        let (page_start, page_of, page_entry_of) =
            Self::lay_out(self.page_entries, &place_of, word_count);
        let (section_start, section_of, section_entry_of) =
            Self::lay_out(self.section_entries, &place_of, word_count);
        let page_count = self.pages.len();
        DocsAiLanguageIndex {
            language: self.language,
            pages: self.pages,
            average_body_length: self.body_lengths as f64 / page_count.max(1) as f64,
            average_section_length: self.section_lengths as f64
                / f64::from(self.section_count.max(1)),
            vocabulary: DocsVocabulary::from_sorted(sorted, page_counts),
            page_start,
            page_of,
            page_entry_of,
            section_start,
            section_of,
            section_entry_of,
        }
    }
}
