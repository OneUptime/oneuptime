//! Documentation search/read trait and Dashboard page finder for Ask AI
//! (`search_docs`, `read_docs`, `find_dashboard_page`, Node's `DocsTools.ts` and
//! `DashboardPageFinder.ts`).
//!
//! `ou-ai` does not depend on `ou-frontend-host` so the crate graph stays acyclic. The app
//! binary installs a [`DocsToolReader`] at startup via [`install_docs_tool_reader`], and
//! tests or callers may also override it per executor with
//! [`crate::toolbox::PgClickHouseToolExecutor::with_docs_tool_reader`].

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};
use unicode_normalization::UnicodeNormalization;

/// Default documentation language code (`DEFAULT_DOCS_LANGUAGE`).
pub const DEFAULT_DOCS_LANGUAGE: &str = "en";

/// Supported documentation language codes matching `packages/App/FeatureSet/Docs`.
pub const SUPPORTED_DOCS_LANGUAGES: &[&str] = &[
    "en", "de", "fr", "es", "it", "pt", "nl", "da", "no", "sv", "ru", "ja", "ko", "zh-CN", "zh-TW",
    "hi", "fa",
];

/// Maximum characters returned from a single `read_docs` call (`MAX_DOCS_READ_CHARS`).
pub const MAX_DOCS_READ_CHARS: usize = 24_000;

/// Returned when no docs reader is installed on this server (`DOCS_UNAVAILABLE_MESSAGE`).
pub const DOCS_UNAVAILABLE_MESSAGE: &str =
    "The docs are not available to this conversation. Say that you could not read OneUptime's docs here, and do not answer from memory.";

/// One heading/section inside a documentation page (`AIDocsSection`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocsSection {
    /// Heading text as displayed.
    pub title: String,
    /// Anchor slug without leading `#`.
    pub anchor: String,
}

/// One search match returned by [`DocsToolReader::search`] (`AIDocsSearchHit`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocsSearchHit {
    /// Page slug path (e.g. `"monitor/website-monitor"`).
    pub page: String,
    /// Page title.
    pub title: String,
    /// Sidebar group/category name.
    pub group: String,
    /// Best matching section on the page, if any.
    pub section: Option<DocsSection>,
    /// Short first-paragraph summary.
    pub summary: String,
    /// Actual language the matched page was read in (may fall back to `"en"`).
    pub language: String,
}

/// One full documentation page returned by [`DocsToolReader::read_page`] (`AIDocsPage`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocsPage {
    /// Page slug path (e.g. `"monitor/website-monitor"`).
    pub page: String,
    /// Page title.
    pub title: String,
    /// Sidebar group/category name.
    pub group: String,
    /// Actual language the page was read in.
    pub language: String,
    /// Headings present on the page.
    pub sections: Vec<DocsSection>,
    /// Full Markdown body of the page.
    pub markdown: String,
}

/// Abstraction over the documentation corpus served by OneUptime (`AIDocsReader`).
#[async_trait]
pub trait DocsToolReader: Send + Sync + std::fmt::Debug {
    /// Searches documentation pages matching `query` in `language` (falling back to English).
    async fn search(&self, query: &str, language: &str, limit: usize) -> Vec<DocsSearchHit>;

    /// Reads one documentation page by slug path in `language` (falling back to English).
    async fn read_page(&self, page: &str, language: &str) -> Option<DocsPage>;
}

static INSTALLED_DOCS_READER: OnceLock<Arc<dyn DocsToolReader>> = OnceLock::new();

/// Installs the process-wide [`DocsToolReader`] (called once by `ou-app` at startup).
pub fn install_docs_tool_reader(reader: Arc<dyn DocsToolReader>) {
    let _ = INSTALLED_DOCS_READER.set(reader);
}

/// Returns the installed process-wide [`DocsToolReader`], if any.
pub fn installed_docs_tool_reader() -> Option<Arc<dyn DocsToolReader>> {
    INSTALLED_DOCS_READER.get().cloned()
}

/// Normalizes a caller-supplied language code to one of [`SUPPORTED_DOCS_LANGUAGES`]
/// (matching Node's `getDocsLanguageArgument`).
pub fn normalize_docs_language(raw: Option<&str>) -> &'static str {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return DEFAULT_DOCS_LANGUAGE;
    };
    if let Some(&exact) = SUPPORTED_DOCS_LANGUAGES.iter().find(|&&code| code == raw) {
        return exact;
    }
    let lowered = raw.to_ascii_lowercase();
    if lowered == "zh-cn" || lowered == "zh-hans" || lowered == "zh_cn" {
        return "zh-CN";
    }
    if lowered == "zh-tw" || lowered == "zh-hant" || lowered == "zh_tw" {
        return "zh-TW";
    }
    let base = lowered.split(['-', '_']).next().unwrap_or("");
    SUPPORTED_DOCS_LANGUAGES
        .iter()
        .copied()
        .find(|&code| code == base)
        .unwrap_or(DEFAULT_DOCS_LANGUAGE)
}

/// Extracts one section from `page` by anchor or heading title, ignoring fenced code blocks
/// (matching Node's `findDocsSection`).
pub fn find_docs_section(page: &DocsPage, wanted: &str) -> Option<(DocsSection, String)> {
    let normalized = wanted.trim().trim_start_matches('#').to_lowercase();
    if normalized.is_empty() {
        return None;
    }
    let section = page.sections.iter().find(|candidate| {
        candidate.anchor.to_lowercase() == normalized
            || candidate.title.trim().to_lowercase() == normalized
    })?;
    let wanted_title = section.title.trim().to_lowercase();

    let lines: Vec<&str> = page.markdown.lines().collect();
    let mut start: Option<usize> = None;
    let mut level: usize = 0;
    let mut in_fence = false;

    for (idx, line) in lines.iter().enumerate() {
        let trimmed_start = line.trim_start();
        if trimmed_start.starts_with("```") || trimmed_start.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let Some((heading_level, heading_text)) = parse_markdown_heading(line) else {
            continue;
        };
        if start.is_none() {
            let cleaned: String = heading_text
                .chars()
                .filter(|c| !matches!(c, '`' | '*' | '_'))
                .collect();
            if cleaned.trim().to_lowercase() == wanted_title {
                start = Some(idx);
                level = heading_level;
            }
            continue;
        }
        if heading_level <= level {
            let start_idx = start?;
            return Some((
                section.clone(),
                lines[start_idx..idx].join("\n").trim().to_string(),
            ));
        }
    }

    let start_idx = start?;
    Some((
        section.clone(),
        lines[start_idx..].join("\n").trim().to_string(),
    ))
}

fn parse_markdown_heading(line: &str) -> Option<(usize, &str)> {
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = line.get(hashes..)?;
    if !rest.starts_with([' ', '\t']) {
        return None;
    }
    let stripped = rest.trim().trim_end_matches('#').trim();
    if stripped.is_empty() {
        return None;
    }
    Some((hashes, stripped))
}

/// Kind of entry in the Dashboard page catalog (`AIDashboardPageKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DashboardPageKind {
    Page,
    Setting,
    Action,
}

/// One Dashboard page entry from `DashboardPages.json` (`AIDashboardPage`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardPage {
    /// English title shown in the Dashboard.
    pub title: String,
    /// The key its button is drawn by, where that is not the title.
    #[serde(default)]
    pub title_key: Option<String>,
    /// What fills `title_key`, where it is a template: another product's name.
    #[serde(default)]
    pub title_values: Option<BTreeMap<String, String>>,
    /// Menu breadcrumb path (`["Project Settings", "Advanced"]`).
    #[serde(rename = "where", default)]
    pub where_path: Vec<String>,
    /// Extra search keywords.
    #[serde(default)]
    pub keywords: Vec<String>,
    /// Route template (`"/dashboard/:projectId/settings/api-keys"`).
    pub path: String,
    /// Whether this entry is a page, setting, or action.
    pub kind: DashboardPageKind,
    /// Whether this page is only offered when billing is enabled.
    #[serde(default)]
    pub billing: bool,
}

/// Loads and caches the full embedded Dashboard page catalog (`DashboardPages.json`).
pub fn dashboard_pages() -> &'static [DashboardPage] {
    static DASHBOARD_PAGES: OnceLock<Vec<DashboardPage>> = OnceLock::new();
    DASHBOARD_PAGES.get_or_init(|| {
        serde_json::from_str(include_str!("../data/dashboard_pages.json")).unwrap_or_default()
    })
}

const IGNORED_PAGE_WORDS: &[&str] = &["a", "an", "and", "for", "my", "of", "page", "the", "to"];
const ENGLISH_WORD_ENDINGS: &[&str] = &["ing", "ed", "es", "s"];

/// Tokenizes a Dashboard page title, breadcrumb, or query (matching `tokenizePageName`).
pub fn tokenize_page_name(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    for ch in text.nfkc().collect::<String>().to_lowercase().chars() {
        if ch.is_alphanumeric() {
            current.push(ch);
        } else if !current.is_empty() {
            push_stemmed_token(&mut tokens, std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        push_stemmed_token(&mut tokens, current);
    }
    tokens
}

fn push_stemmed_token(tokens: &mut Vec<String>, mut word: String) {
    if word.is_empty() || IGNORED_PAGE_WORDS.contains(&word.as_str()) {
        return;
    }
    if word.bytes().all(|b| b.is_ascii_lowercase()) {
        for &ending in ENGLISH_WORD_ENDINGS {
            if word.ends_with(ending) && word.len().saturating_sub(ending.len()) >= 3 {
                word.truncate(word.len() - ending.len());
                break;
            }
        }
    }
    tokens.push(word);
}

/// How well a page fits the words of a query, or none when it has none of them. Its title counts
/// most, then what else it is called, then where it is; a page named exactly so, or by its name
/// and where it is, comes before every page that only mentions its words.
pub(crate) fn page_score(
    query: &[String],
    title: &[String],
    keywords: &[String],
    place: &[String],
) -> Option<f64> {
    let mut score = 0.0_f64;
    let mut matched = 0_usize;
    for term in query {
        let term_score = (if title.contains(term) { 4.0 } else { 0.0 })
            + (if keywords.contains(term) { 2.0 } else { 0.0 })
            + (if place.contains(term) { 1.5 } else { 0.0 });
        if term_score > 0.0 {
            matched += 1;
            score += term_score;
        }
    }
    if matched == 0 {
        return None;
    }
    let mut rest_of_query = query.iter().filter(|term| !title.contains(term)).peekable();
    let is_named_with_place = !title.is_empty()
        && title.iter().all(|term| query.contains(term))
        && rest_of_query.peek().is_some()
        && rest_of_query.all(|term| place.contains(term));
    if title == query {
        score += 26.0;
    } else if is_named_with_place {
        score += 24.0;
    }
    // Words of the query the page has none of count against it.
    Some(score * (matched as f64) / (query.len() as f64))
}

/// The pages of the project that fit `query` best, best first (`DashboardPageFinder.find`). With
/// `place`, only the pages that are there: two pages may share a name in one area, and where it
/// is says which one is meant.
pub fn find_dashboard_pages(
    query: &str,
    place: Option<&str>,
    limit: usize,
    is_billing_enabled: bool,
) -> Vec<&'static DashboardPage> {
    let query = tokenize_page_name(query);
    if query.is_empty() {
        return Vec::new();
    }
    let place = place.map(tokenize_page_name);
    let mut scored: Vec<(f64, &DashboardPage)> = dashboard_pages()
        .iter()
        .enumerate()
        .filter(|(_, page)| is_billing_enabled || !page.billing)
        .filter_map(|(position, page)| {
            let page_place = tokenize_page_name(&page.where_path.join(" "));
            if place.as_ref().is_some_and(|place| page_place != *place) {
                return None;
            }
            let score = page_score(
                &query,
                &tokenize_page_name(&page.title),
                &tokenize_page_name(&page.keywords.join(" ")),
                &page_place,
            )?;
            // A page before a setting on it, before an action, between equal matches.
            let kind_bonus = match page.kind {
                DashboardPageKind::Page => 0.3,
                DashboardPageKind::Setting => 0.2,
                DashboardPageKind::Action => 0.1,
            };
            Some((score + kind_bonus - (position as f64) / 1_000_000.0, page))
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    scored
        .into_iter()
        .take(limit.max(1))
        .map(|(_, page)| page)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dashboard_catalog_loads_full_pages_and_ranks_exact_matches_first() {
        assert!(
            dashboard_pages().len() > 100,
            "expected full DashboardPages.json catalog"
        );
        let hits = find_dashboard_pages("Notification Methods", None, 5, false);
        assert!(!hits.is_empty());
        assert_eq!(hits[0].title, "Notification Methods");
        assert!(hits[0].path.contains("notification-methods"));
    }

    #[test]
    fn dashboard_page_finder_filters_by_place_and_billing() {
        let billing_off = find_dashboard_pages("Billing", None, 10, false);
        assert!(billing_off.iter().all(|p| !p.billing));

        let billing_on = find_dashboard_pages("Billing", None, 10, true);
        assert!(billing_on.iter().any(|p| p.billing));

        let hits = find_dashboard_pages("API Keys", Some("Project Settings > Advanced"), 5, false);
        assert!(!hits.is_empty());
        assert_eq!(hits[0].title, "API Keys");
        assert!(hits
            .iter()
            .all(|p| tokenize_page_name(&p.where_path.join(" "))
                == tokenize_page_name("Project Settings > Advanced")));

        // Partial place must not match a nested place (exact `where` disambiguation).
        let partial_hits = find_dashboard_pages("API Keys", Some("Project Settings"), 5, false);
        assert!(partial_hits.is_empty());
    }

    #[test]
    fn find_docs_section_extracts_matching_heading_and_skips_code_fences() {
        let page = DocsPage {
            page: "monitor/website-monitor".to_string(),
            title: "Website Monitor".to_string(),
            group: "Monitoring".to_string(),
            language: "en".to_string(),
            sections: vec![
                DocsSection {
                    title: "Setup".to_string(),
                    anchor: "setup".to_string(),
                },
                DocsSection {
                    title: "Alerts".to_string(),
                    anchor: "alerts".to_string(),
                },
            ],
            markdown: "# Website Monitor\n\nIntro\n\n## Setup\n\n```md\n## Alerts\nfake heading\n```\n\nStep 1.\n\n## Alerts\n\nReal alerts section.\n".to_string(),
        };
        let found = find_docs_section(&page, "#setup");
        assert!(found.is_some(), "expected Setup section");
        if let Some((sec, md)) = found {
            assert_eq!(sec.title, "Setup");
            assert!(md.contains("Step 1."));
            assert!(!md.contains("Real alerts section."));
        }
        // Empty target returns None; final section runs cleanly to EOF
        assert!(find_docs_section(&page, "  # ").is_none());
        let last = find_docs_section(&page, "alerts");
        assert!(last
            .as_ref()
            .is_some_and(|(sec, md)| sec.title == "Alerts" && md.contains("Real alerts section.")));
    }

    #[test]
    fn normalize_docs_language_handles_regions_and_fallbacks() {
        assert_eq!(normalize_docs_language(None), "en");
        assert_eq!(normalize_docs_language(Some("de-DE")), "de");
        assert_eq!(normalize_docs_language(Some("zh-cn")), "zh-CN");
        assert_eq!(normalize_docs_language(Some("ZH-HANT")), "zh-TW");
        assert_eq!(normalize_docs_language(Some("xx-unknown")), "en");
    }
}
