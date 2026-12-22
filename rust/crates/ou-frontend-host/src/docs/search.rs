//! Full-text typo-tolerant docs search index, snippets, and glossary types.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use unicode_normalization::UnicodeNormalization;

use super::*;

// ============================================================================
// Full-Text Server Search (h2/h3 chunking, typos, prefix, synonyms, weights)
// ============================================================================

/// A single search hit returned by `/docs/search/:lang.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocsSearchResult {
    /// Page title or section heading.
    pub title: String,
    /// Breadcrumb (`group` or `group · page`).
    pub where_label: String,
    /// Localized URL (including `#anchor` for section hits).
    pub url: String,
    /// Excerpt around the matched term (~160 chars, ~50 char lead).
    pub snippet: String,
    /// `true` when this result points to an `h2`/`h3` section.
    pub is_section: bool,
    /// `true` when the page is marked `isGuide` in `DocsNav`.
    pub is_guide: bool,
}

/// JSON response returned by `/docs/search/:lang.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocsSearchAnswer {
    /// Trimmed query string.
    pub query: String,
    /// Ranked hits (at most `limit`, max 3 per page).
    pub results: Vec<DocsSearchResult>,
    /// Matched vocabulary terms for client highlighting.
    pub words: Vec<String>,
}

/// Outline entry returned by `/docs/search-index/:lang.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocsSearchOutlineEntry {
    /// Page title.
    pub title: String,
    /// Sidebar group title.
    pub group: String,
    /// Localized page URL.
    pub url: String,
    /// First-paragraph summary.
    pub summary: String,
    /// Heading titles on this page.
    pub headings: Vec<String>,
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

#[derive(Debug, Clone)]
pub(super) struct IndexedSection {
    pub(super) heading: String,
    pub(super) anchor: String,
    pub(super) text: String,
    token_counts: HashMap<String, usize>,
    word_count: usize,
    heading_tokens: HashSet<String>,
}

#[derive(Debug, Clone)]
pub(super) struct IndexedPage {
    pub(super) page_key: String,
    pub(super) title: String,
    pub(super) group: String,
    is_guide: bool,
    pub(super) summary: String,
    full_text: String,
    title_tokens: HashSet<String>,
    group_tokens: HashSet<String>,
    summary_tokens: HashSet<String>,
    headings_tokens: HashSet<String>,
    text_counts: HashMap<String, usize>,
    pub(super) sections: Vec<IndexedSection>,
}

fn tokenize_search_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut cur = String::new();
    for ch in text.nfc().flat_map(char::to_lowercase) {
        if ch.is_alphanumeric() {
            cur.push(ch);
        } else if !cur.is_empty() {
            words.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    words
}

fn is_question_word(word: &str) -> bool {
    matches!(
        word,
        "how"
            | "what"
            | "why"
            | "where"
            | "when"
            | "which"
            | "who"
            | "can"
            | "do"
            | "does"
            | "did"
            | "is"
            | "are"
            | "to"
            | "a"
            | "an"
            | "the"
            | "my"
            | "i"
            | "in"
            | "of"
            | "for"
            | "on"
            | "wie"
            | "was"
            | "ich"
            | "meine"
            | "comment"
            | "pourquoi"
            | "une"
            | "como"
            | "cómo"
            | "qué"
            | "как"
            | "что"
            | "мой"
            | "hvordan"
    )
}

fn synonyms_for(word: &str) -> &'static [&'static str] {
    match word {
        "pager" | "pagerduty" | "paging" => &["on-call", "oncall", "escalation"],
        "oncall" => &["on-call", "escalation"],
        "ssl" | "https" => &["tls", "certificate"],
        "cert" | "certs" => &["certificate", "tls"],
        "k8s" => &["kubernetes"],
        "downtime" | "outage" => &["incident", "monitor"],
        "alerting" | "alerts" => &["alert", "monitor"],
        "logs" => &["log", "telemetry"],
        "metrics" => &["metric", "telemetry"],
        "traces" => &["trace", "telemetry"],
        "sso" => &["saml", "oidc", "identity"],
        _ => &[],
    }
}

/// Damerau-Levenshtein edit distance (optimal string alignment) between two words.
pub fn damerau_levenshtein(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let m = a_chars.len();
    let n = b_chars.len();
    if m == 0 {
        return n;
    }
    if n == 0 {
        return m;
    }
    let mut d = vec![vec![0usize; n + 1]; m + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=m {
        for j in 1..=n {
            let cost = usize::from(a_chars[i - 1] != b_chars[j - 1]);
            let del = d[i - 1][j] + 1;
            let ins = d[i][j - 1] + 1;
            let sub = d[i - 1][j - 1] + cost;
            let mut best = del.min(ins).min(sub);
            if i > 1
                && j > 1
                && a_chars[i - 1] == b_chars[j - 2]
                && a_chars[i - 2] == b_chars[j - 1]
            {
                best = best.min(d[i - 2][j - 2] + 1);
            }
            d[i][j] = best;
        }
    }
    d[m][n]
}

fn typo_allowance(word: &str) -> usize {
    let len = word.chars().count();
    if len >= 8 {
        2
    } else if len >= 5 {
        1
    } else {
        0
    }
}

fn build_snippet(text: &str, matched_words: &[String]) -> String {
    let clean: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.chars().count() <= DOCS_SEARCH_SNIPPET_LENGTH {
        return clean;
    }
    let lower = clean.to_lowercase();
    let first_match_byte = matched_words
        .iter()
        .filter_map(|w| lower.find(w))
        .min()
        .unwrap_or(0);
    let match_char_idx = lower[..first_match_byte].chars().count();
    let start_char = match_char_idx.saturating_sub(DOCS_SEARCH_SNIPPET_LEAD);
    let chars: Vec<char> = clean.chars().collect();
    let end_char = (start_char + DOCS_SEARCH_SNIPPET_LENGTH).min(chars.len());
    let slice: String = chars[start_char..end_char].iter().collect();
    let prefix = if start_char > 0 { "…" } else { "" };
    let suffix = if end_char < chars.len() { "…" } else { "" };
    format!("{prefix}{}{suffix}", slice.trim())
}

fn split_markdown_into_sections(markdown: &str) -> (String, Vec<IndexedSection>) {
    let body = strip_leading_h1_line(markdown);
    let mut intro_lines = Vec::new();
    let mut sections: Vec<(String, String, Vec<String>)> = Vec::new();
    let mut current: Option<(String, String, Vec<String>)> = None;
    let mut in_fence = false;

    for line in body.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if !in_fence && (trimmed.starts_with("## ") || trimmed.starts_with("### ")) {
            if let Some(prev) = current.take() {
                sections.push(prev);
            }
            let heading = trimmed
                .trim_start_matches('#')
                .trim()
                .trim_end_matches('#')
                .trim()
                .to_string();
            let anchor = slugify_markdown_heading(&heading);
            current = Some((heading, anchor, Vec::new()));
        } else if let Some((_, _, ref mut lines)) = current {
            lines.push(line.to_string());
        } else {
            intro_lines.push(line.to_string());
        }
    }
    if let Some(prev) = current {
        sections.push(prev);
    }

    let summary = intro_lines
        .iter()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with('!'))
        .take(3)
        .collect::<Vec<_>>()
        .join(" ");

    let indexed = sections
        .into_iter()
        .map(|(heading, anchor, lines)| {
            let text = lines.join(" ");
            let heading_tokens: HashSet<String> =
                tokenize_search_words(&heading).into_iter().collect();
            let section_words = tokenize_search_words(&text);
            let word_count = section_words.len();
            let mut token_counts: HashMap<String, usize> = HashMap::new();
            for word in section_words {
                *token_counts.entry(word).or_insert(0) += 1;
            }
            IndexedSection {
                heading,
                anchor,
                text,
                token_counts,
                word_count,
                heading_tokens,
            }
        })
        .collect();

    (summary, indexed)
}

/// Per-language full-text search index over all docs pages and `h2`/`h3` sections.
#[derive(Debug, Clone, Default)]
pub struct DocsLanguageSearchIndex {
    pub(super) pages: Vec<IndexedPage>,
    vocabulary: Vec<String>,
    doc_freq: HashMap<String, usize>,
    avg_section_len: f64,
}

impl DocsLanguageSearchIndex {
    /// Builds a search index for a set of `(nav_link, group_title, markdown)` tuples.
    pub fn build(entries: &[(&DocsNavLink, &str, String)]) -> Self {
        let mut pages = Vec::with_capacity(entries.len());
        let mut vocab_set = HashSet::new();
        let mut doc_freq: HashMap<String, usize> = HashMap::new();
        let mut total_section_words = 0usize;
        let mut section_count = 0usize;

        for (link, group, markdown) in entries {
            let Some(page_key) = link.page_key() else {
                continue;
            };
            let title = markdown
                .lines()
                .next()
                .and_then(|l| l.trim().strip_prefix("# "))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&link.title)
                .to_string();

            let (summary, sections) = split_markdown_into_sections(markdown);
            let title_tokens: HashSet<String> = tokenize_search_words(&title).into_iter().collect();
            let group_tokens: HashSet<String> = tokenize_search_words(group).into_iter().collect();
            let summary_tokens: HashSet<String> =
                tokenize_search_words(&summary).into_iter().collect();
            let mut headings_tokens = HashSet::new();
            let mut full_parts = vec![summary.clone()];
            for s in &sections {
                headings_tokens.extend(s.heading_tokens.iter().cloned());
                total_section_words += s.word_count;
                section_count += 1;
                full_parts.push(s.heading.clone());
                full_parts.push(s.text.clone());
            }
            let full_text = full_parts.join(" ");
            let mut text_counts: HashMap<String, usize> = HashMap::new();
            for word in tokenize_search_words(&full_text) {
                *text_counts.entry(word).or_insert(0) += 1;
            }

            let mut page_terms: HashSet<&str> = HashSet::new();
            page_terms.extend(title_tokens.iter().map(String::as_str));
            page_terms.extend(group_tokens.iter().map(String::as_str));
            page_terms.extend(summary_tokens.iter().map(String::as_str));
            page_terms.extend(headings_tokens.iter().map(String::as_str));
            page_terms.extend(text_counts.keys().map(String::as_str));
            for term in page_terms {
                *doc_freq.entry(term.to_string()).or_insert(0) += 1;
                vocab_set.insert(term.to_string());
            }

            pages.push(IndexedPage {
                page_key: page_key.to_string(),
                title,
                group: (*group).to_string(),
                is_guide: link.is_guide,
                summary,
                full_text,
                title_tokens,
                group_tokens,
                summary_tokens,
                headings_tokens,
                text_counts,
                sections,
            });
        }

        let mut vocabulary: Vec<String> = vocab_set.into_iter().collect();
        vocabulary.sort();
        let avg_section_len = (total_section_words as f64 / section_count.max(1) as f64).max(1.0);
        Self {
            pages,
            vocabulary,
            doc_freq,
            avg_section_len,
        }
    }

    fn pages_holding(&self, term: &str) -> usize {
        self.doc_freq.get(term).copied().unwrap_or(0)
    }

    /// Inverse document frequency matching `DocsSearch.ts`: `ln(1 + N / (1 + df))`.
    fn idf(&self, term: &str) -> f64 {
        (1.0 + (self.pages.len() as f64) / (1.0 + self.pages_holding(term) as f64)).ln()
    }

    fn resolve_query_word(&self, word: &str) -> Vec<(String, f64)> {
        let mut alts: Vec<(String, f64)> = Vec::new();
        let syns = synonyms_for(word);
        let exact_weight = if syns.is_empty() { 1.0 } else { 0.3 };

        if self
            .vocabulary
            .binary_search_by(|v| v.as_str().cmp(word))
            .is_ok()
        {
            alts.push((word.to_string(), exact_weight));
        }
        for &syn in syns {
            for syn_tok in tokenize_search_words(syn) {
                if self.vocabulary.binary_search(&syn_tok).is_ok() {
                    alts.push((syn_tok, 1.0));
                } else {
                    for cand in self
                        .vocabulary
                        .iter()
                        .filter(|v| v.starts_with(&syn_tok))
                        .take(4)
                    {
                        alts.push((cand.clone(), 0.95));
                    }
                }
            }
        }
        // Prefix matches ("kube" -> "kubernetes"), weighted by usage (`DocsSearch.addByUse`)
        if word.chars().count() >= 3 {
            let prefix_weight = if alts.is_empty() { 0.7 } else { 0.3 };
            let prefixes: Vec<&String> = self
                .vocabulary
                .iter()
                .filter(|v| v.starts_with(word) && v.as_str() != word)
                .take(12)
                .collect();
            let most_used = prefixes
                .iter()
                .map(|cand| self.pages_holding(cand))
                .max()
                .unwrap_or(1)
                .max(1) as f64;
            for cand in prefixes {
                let use_scale = 0.5 + 0.5 * (self.pages_holding(cand) as f64 / most_used);
                alts.push((cand.clone(), prefix_weight * use_scale));
            }
        }
        // Typo edit-distance tolerance, weighted by usage (`DocsSearch.addByUse`)
        let max_edits = typo_allowance(word);
        if max_edits > 0 && alts.is_empty() {
            let mut typos: Vec<(usize, &String)> = self
                .vocabulary
                .iter()
                .filter_map(|cand| {
                    let diff = cand.chars().count().abs_diff(word.chars().count());
                    if diff > max_edits {
                        return None;
                    }
                    let dist = damerau_levenshtein(word, cand);
                    (dist >= 1 && dist <= max_edits).then_some((dist, cand))
                })
                .collect();
            typos.sort_by_key(|&(d, _)| d);
            let top_typos: Vec<(usize, &String)> = typos.into_iter().take(6).collect();
            let most_used = top_typos
                .iter()
                .map(|&(_, cand)| self.pages_holding(cand))
                .max()
                .unwrap_or(1)
                .max(1) as f64;
            for (dist, cand) in top_typos {
                let base_w = if dist == 1 { 0.75 } else { 0.5 };
                let use_scale = 0.5 + 0.5 * (self.pages_holding(cand) as f64 / most_used);
                alts.push((cand.clone(), base_w * use_scale));
            }
        }
        alts
    }

    /// Best field weight for `term` on `page` (`DocsSearch.pageFieldWeight`).
    fn page_field_weight(page: &IndexedPage, term: &str) -> f64 {
        const PAGE_TITLE_W: f64 = 10.0;
        const SUMMARY_W: f64 = 3.0;
        const HEADINGS_W: f64 = 3.0;
        const GROUP_W: f64 = 2.0;
        const PAGE_TEXT_W: f64 = 1.5;

        let count = page.text_counts.get(term).copied().unwrap_or(0) as f64;
        let mut field_score = 0.0_f64;
        if page.title_tokens.contains(term) {
            field_score = field_score.max(PAGE_TITLE_W);
        }
        if page.summary_tokens.contains(term) {
            field_score = field_score.max(SUMMARY_W);
        }
        if page.headings_tokens.contains(term) {
            field_score = field_score.max(HEADINGS_W);
        }
        if page.group_tokens.contains(term) {
            field_score = field_score.max(GROUP_W);
        }
        if count > 0.0 {
            field_score = field_score.max((PAGE_TEXT_W * count) / (count + 2.0));
        }
        field_score
    }

    /// BM25 length-normalized field weight for `term` on `sec` (`DocsSearch.sectionFieldWeight`).
    fn section_field_weight(&self, page: &IndexedPage, sec: &IndexedSection, term: &str) -> f64 {
        const SECTION_TITLE_W: f64 = 8.0;
        const PAGE_TITLE_FOR_SECTION_W: f64 = 2.0;
        const SECTION_TEXT_W: f64 = 3.0;

        let count = sec.token_counts.get(term).copied().unwrap_or(0) as f64;
        let length_ratio = sec.word_count as f64 / self.avg_section_len;
        let mut field_score = 0.0_f64;
        if sec.heading_tokens.contains(term) {
            field_score = field_score.max(SECTION_TITLE_W);
        }
        if count > 0.0 {
            let bm25 = (SECTION_TEXT_W * count) / (count + 1.5 * (0.25 + 0.75 * length_ratio));
            field_score = field_score.max(bm25);
        }
        if page.title_tokens.contains(term) {
            field_score = field_score.max(PAGE_TITLE_FOR_SECTION_W);
        }
        field_score
    }

    /// Executes full-text search with `DocsSearch.ts`'s field weights, per-word IDF weights,
    /// BM25 section-length normalization, usage-weighted prefix/typo alternatives, synonyms,
    /// question-word stripping, guide boost, and max 3 hits/page.
    pub fn search(&self, raw_query: &str, lang: &str, limit: Option<usize>) -> DocsSearchAnswer {
        // DocsSearch.rank: `query.slice(0, 100)` (UTF-16 code units), then trimmed.
        let bounded = js_prefix(raw_query, DOCS_SEARCH_QUERY_MAX_LENGTH)
            .trim_matches(is_js_space)
            .to_string();
        if bounded.is_empty() {
            return DocsSearchAnswer {
                query: String::new(),
                results: Vec::new(),
                words: Vec::new(),
            };
        }

        let max_results = limit
            .unwrap_or(DOCS_SEARCH_DEFAULT_LIMIT)
            .clamp(1, DOCS_SEARCH_MAX_LIMIT);

        let all_tokens = tokenize_search_words(&bounded);
        let filtered: Vec<String> = all_tokens
            .iter()
            .filter(|w| !is_question_word(w))
            .cloned()
            .collect();
        let query_words = if filtered.is_empty() {
            all_tokens
        } else {
            filtered
        };
        let phrase_lower = bounded.to_lowercase();
        let use_phrase_boost = query_words.len() >= 3;

        let resolved_words: Vec<Vec<(String, f64)>> = query_words
            .iter()
            .map(|word| self.resolve_query_word(word))
            .collect();

        const GUIDE_BOOST: f64 = 1.4;
        const PHRASE_BOOST: f64 = 3.0;
        const NAME_BOOST: f64 = 3.0;

        struct ScoredHit<'a> {
            page: &'a IndexedPage,
            section: Option<&'a IndexedSection>,
            score: f64,
            matched_words: usize,
            terms: Vec<String>,
        }

        let mut scored: Vec<ScoredHit<'_>> = Vec::new();
        let active_words = resolved_words.iter().filter(|a| !a.is_empty()).count();
        if active_words == 0 {
            return DocsSearchAnswer {
                query: bounded,
                results: Vec::new(),
                words: Vec::new(),
            };
        }

        for page in &self.pages {
            // Score page-level hit
            let mut page_score = 0.0_f64;
            let mut page_matched = 0usize;
            let mut page_terms = Vec::new();
            for alts in &resolved_words {
                if alts.is_empty() {
                    continue;
                }
                let mut best: Option<(f64, &str)> = None;
                for (term, mw) in alts {
                    let total = Self::page_field_weight(page, term) * self.idf(term) * mw;
                    if total > best.map_or(0.0, |(score, _)| score) {
                        best = Some((total, term.as_str()));
                    }
                }
                if let Some((score, term)) = best {
                    page_score += score;
                    page_matched += 1;
                    page_terms.push(term.to_string());
                }
            }
            if page_score > 0.0 {
                if page.title.to_lowercase() == phrase_lower {
                    page_score *= NAME_BOOST;
                }
                if use_phrase_boost && page.full_text.to_lowercase().contains(&phrase_lower) {
                    page_score *= PHRASE_BOOST;
                }
                if page.is_guide {
                    page_score *= GUIDE_BOOST;
                }
                scored.push(ScoredHit {
                    page,
                    section: None,
                    score: page_score,
                    matched_words: page_matched,
                    terms: page_terms,
                });
            }

            // Score each h2/h3 section
            for sec in &page.sections {
                let mut sec_score = 0.0_f64;
                let mut sec_matched = 0usize;
                let mut sec_terms = Vec::new();
                for alts in &resolved_words {
                    if alts.is_empty() {
                        continue;
                    }
                    let mut best: Option<(f64, &str)> = None;
                    for (term, mw) in alts {
                        let total =
                            self.section_field_weight(page, sec, term) * self.idf(term) * mw;
                        if total > best.map_or(0.0, |(score, _)| score) {
                            best = Some((total, term.as_str()));
                        }
                    }
                    if let Some((score, term)) = best {
                        sec_score += score;
                        sec_matched += 1;
                        sec_terms.push(term.to_string());
                    }
                }
                if sec_score > 0.0 {
                    if use_phrase_boost && sec.text.to_lowercase().contains(&phrase_lower) {
                        sec_score *= PHRASE_BOOST;
                    }
                    if page.is_guide {
                        sec_score *= GUIDE_BOOST;
                    }
                    scored.push(ScoredHit {
                        page,
                        section: Some(sec),
                        score: sec_score,
                        matched_words: sec_matched,
                        terms: sec_terms,
                    });
                }
            }
        }

        // Prefer results matching all query words; fall back to partial matches if none match all
        let has_full = scored.iter().any(|h| h.matched_words == active_words);
        if has_full {
            scored.retain(|h| h.matched_words == active_words);
        }

        scored.sort_by(|a, b| {
            b.matched_words
                .cmp(&a.matched_words)
                .then_with(|| b.score.total_cmp(&a.score))
        });

        let mut per_page_count: HashMap<&str, usize> = HashMap::new();
        let mut results = Vec::new();
        let mut words_seen = HashSet::new();
        let mut words_out = Vec::new();

        for hit in scored {
            if results.len() >= max_results {
                break;
            }
            let count = per_page_count
                .entry(hit.page.page_key.as_str())
                .or_insert(0);
            if *count >= DOCS_SEARCH_RESULTS_PER_PAGE {
                continue;
            }
            *count += 1;

            for t in &hit.terms {
                if words_seen.insert(t.clone()) {
                    words_out.push(t.clone());
                }
            }

            let (title, where_label, url, snippet, is_section) = match hit.section {
                Some(sec) => (
                    sec.heading.clone(),
                    format!("{} · {}", hit.page.group, hit.page.title),
                    format!("/docs/{lang}/{}#{}", hit.page.page_key, sec.anchor),
                    build_snippet(&sec.text, &hit.terms),
                    true,
                ),
                None => (
                    hit.page.title.clone(),
                    hit.page.group.clone(),
                    format!("/docs/{lang}/{}", hit.page.page_key),
                    build_snippet(&hit.page.full_text, &hit.terms),
                    false,
                ),
            };

            results.push(DocsSearchResult {
                title,
                where_label,
                url,
                snippet,
                is_section,
                is_guide: hit.page.is_guide,
            });
        }

        DocsSearchAnswer {
            query: bounded,
            results,
            words: words_out,
        }
    }
}
