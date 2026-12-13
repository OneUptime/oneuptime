//! Full `/docs` documentation engine supporting all 17 locales (including RTL `fa`),
//! load-bearing route order, all 9 permanent `301` redirects, `pulldown-cmark`
//! rendering with allow-listed `{{PLACEHOLDER}}` substitution, localized callouts,
//! `screen:<shot>` resolution, French NBSP rules, English anchor aliases on translated
//! headings, full-text typo-tolerant server search, `/docs/llms.txt` & `/docs/llms-full.txt`,
//! `X-Robots-Tag: noindex` raw markdown endpoints, and 2 KiB-capped feedback/search reports
//! (`#13767`).

use crate::ingress::{content_type_for_path, serve_precompressed_file};
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use flate2::read::GzDecoder;
use moka::future::Cache as FutureCache;
use parking_lot::RwLock;
use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use unicode_normalization::UnicodeNormalization;

pub mod translations;
pub mod views;

use views::{
    AlternateLink, DocsPageView, DocsStaticUrls, DocsTailwindStylesheet, DocsViews, PageCategory,
    PageFeedback, PageLink, PagerCategory, PagerLink,
};

// ============================================================================
// 17 Docs Locales (exact parity with Common/Types/Docs/DocsLanguage.ts)
// ============================================================================

/// Default docs language (`"en"`).
pub const DEFAULT_DOCS_LANGUAGE: &str = "en";

/// Strict 2 KiB cap for `/docs/feedback` and `/docs/search/found-nothing` bodies (before & after gzip).
pub const DOCS_REPORT_MAX_BODY_BYTES: usize = 2048;

/// Maximum query length accepted by `/docs/search/:lang.json`.
pub const DOCS_SEARCH_QUERY_MAX_LENGTH: usize = 100;
/// Default search result limit.
pub const DOCS_SEARCH_DEFAULT_LIMIT: usize = 20;
/// Maximum search result limit.
pub const DOCS_SEARCH_MAX_LIMIT: usize = 30;
/// Maximum results returned from a single page.
pub const DOCS_SEARCH_RESULTS_PER_PAGE: usize = 3;
/// Snippet length in characters.
pub const DOCS_SEARCH_SNIPPET_LENGTH: usize = 160;
/// Lead-in characters before the first matched word.
pub const DOCS_SEARCH_SNIPPET_LEAD: usize = 50;

/// Valid one-click "No" reasons for `/docs/feedback`.
pub const DOCS_FEEDBACK_REASONS: &[&str] = &["unclear", "missing", "wrong", "not_found"];

/// First path segments under `/docs/` that are NOT legacy page categories.
pub const NOT_PAGE_CATEGORIES: &[&str] = &["static", "as-markdown", "search-index", "search"];

/// Metadata for a single supported documentation locale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocsLanguage {
    /// BCP-47 locale code used in `/docs/:lang/...`.
    pub code: &'static str,
    /// Native display name.
    pub native_name: &'static str,
    /// English display name.
    pub english_name: &'static str,
    /// HTML `dir` attribute (`"ltr"` or `"rtl"`).
    pub direction: &'static str,
}

/// All 17 supported documentation locales (`fa` is RTL, all others LTR).
pub const SUPPORTED_DOCS_LANGUAGES: &[DocsLanguage] = &[
    DocsLanguage {
        code: "en",
        native_name: "English",
        english_name: "English",
        direction: "ltr",
    },
    DocsLanguage {
        code: "de",
        native_name: "Deutsch",
        english_name: "German",
        direction: "ltr",
    },
    DocsLanguage {
        code: "fr",
        native_name: "Français",
        english_name: "French",
        direction: "ltr",
    },
    DocsLanguage {
        code: "es",
        native_name: "Español",
        english_name: "Spanish",
        direction: "ltr",
    },
    DocsLanguage {
        code: "it",
        native_name: "Italiano",
        english_name: "Italian",
        direction: "ltr",
    },
    DocsLanguage {
        code: "pt",
        native_name: "Português",
        english_name: "Portuguese",
        direction: "ltr",
    },
    DocsLanguage {
        code: "nl",
        native_name: "Nederlands",
        english_name: "Dutch",
        direction: "ltr",
    },
    DocsLanguage {
        code: "da",
        native_name: "Dansk",
        english_name: "Danish",
        direction: "ltr",
    },
    DocsLanguage {
        code: "no",
        native_name: "Norsk",
        english_name: "Norwegian",
        direction: "ltr",
    },
    DocsLanguage {
        code: "sv",
        native_name: "Svenska",
        english_name: "Swedish",
        direction: "ltr",
    },
    DocsLanguage {
        code: "ru",
        native_name: "Русский",
        english_name: "Russian",
        direction: "ltr",
    },
    DocsLanguage {
        code: "ja",
        native_name: "日本語",
        english_name: "Japanese",
        direction: "ltr",
    },
    DocsLanguage {
        code: "ko",
        native_name: "한국어",
        english_name: "Korean",
        direction: "ltr",
    },
    DocsLanguage {
        code: "zh-CN",
        native_name: "简体中文",
        english_name: "Chinese (Simplified)",
        direction: "ltr",
    },
    DocsLanguage {
        code: "zh-TW",
        native_name: "繁體中文",
        english_name: "Chinese (Traditional)",
        direction: "ltr",
    },
    DocsLanguage {
        code: "hi",
        native_name: "हिन्दी",
        english_name: "Hindi",
        direction: "ltr",
    },
    DocsLanguage {
        code: "fa",
        native_name: "فارسی",
        english_name: "Persian",
        direction: "rtl",
    },
];

/// Returns `true` iff `code` is an exact supported docs language code (17 locales).
pub fn is_supported_docs_language(code: &str) -> bool {
    SUPPORTED_DOCS_LANGUAGES.iter().any(|l| l.code == code)
}

/// Returns `"rtl"` for `"fa"`, `"ltr"` for all other locales.
pub fn docs_language_direction(code: &str) -> &'static str {
    SUPPORTED_DOCS_LANGUAGES
        .iter()
        .find(|l| l.code == code)
        .map_or("ltr", |l| l.direction)
}

/// The docs language a language tag stands for, as ReaderLanguage.ts's toSupportedLanguage
/// reads it after toReaderLanguage's trim: Traditional Chinese for zh-TW, zh-HK, zh-MO and
/// zh-Hant; Simplified Chinese for any other `zh-` or `zh_` tag; the code itself when it is
/// one; else its language part (`de-AT` is `de`; no, nb and nn are Norwegian). Lower-cased
/// as JS lower-cases it. `None` for none.
pub fn match_docs_language_tag(tag: &str) -> Option<&'static str> {
    let trimmed = tag.trim_matches(is_js_space);
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_lowercase();
    if matches!(lower.as_str(), "zh-tw" | "zh-hk" | "zh-mo" | "zh-hant")
        || lower.starts_with("zh-hant-")
    {
        return Some("zh-TW");
    }
    if lower == "zh" || lower.starts_with("zh-") || lower.starts_with("zh_") {
        return Some("zh-CN");
    }
    let supported = |code: &str| SUPPORTED_DOCS_LANGUAGES.iter().find(|l| l.code == code);
    if let Some(exact) = supported(trimmed) {
        return Some(exact.code);
    }
    let base = lower.split(['-', '_']).next().unwrap_or("");
    if matches!(base, "no" | "nb" | "nn") {
        return Some("no");
    }
    supported(base).map(|l| l.code)
}

/// The first `units` UTF-16 code units of `text`, as JS's `slice(0, units)` cuts it; a
/// character whose two units the cut would part is left out whole.
fn js_prefix(text: &str, units: usize) -> &str {
    let mut count = 0usize;
    let end = text
        .char_indices()
        .find(|&(_, c)| {
            count += c.len_utf16();
            count > units
        })
        .map_or(text.len(), |(at, _)| at);
    &text[..end]
}

/// The docs language an `Accept-Language` header wants most, as ReaderLanguage.ts's
/// getReaderLanguageFromAcceptLanguage reads it, English when it names none: its first 1024
/// characters and 32 entries; each tag weighted by its first `q` (read as `Number()` reads
/// it, held to 0..1; 1 without one); `*` and a tag weighted 0 left out; the most wanted
/// first, in the order written when two are wanted as much.
pub fn negotiate_docs_language(accept_language: Option<&str>) -> &'static str {
    let header = js_prefix(accept_language.unwrap_or(""), 1024);
    let mut weighted: Vec<(&str, f64)> = Vec::new();
    for part in header.split(',').take(32) {
        let mut pieces = part.split(';');
        let tag = pieces.next().unwrap_or("").trim_matches(is_js_space);
        if tag.is_empty() || tag == "*" {
            continue;
        }
        let weight = pieces
            .find_map(|param| {
                let (name, value) = param.split_once('=')?;
                name.trim_matches(is_js_space)
                    .eq_ignore_ascii_case("q")
                    .then(|| js_number(value))
            })
            .map_or(1.0, |w| {
                if w.is_finite() {
                    w.clamp(0.0, 1.0)
                } else {
                    0.0
                }
            });
        if weight > 0.0 {
            weighted.push((tag, weight));
        }
    }
    weighted.sort_by(|a, b| b.1.total_cmp(&a.1));
    weighted
        .iter()
        .find_map(|(tag, _)| match_docs_language_tag(tag))
        .unwrap_or(DEFAULT_DOCS_LANGUAGE)
}

/// The docs language a request is answered in, as the Node docs server's `pickLanguage`
/// (Index.ts) picks it: the address's language when it is one; else the first entry of
/// `Accept-Language`, in the order written, whose primary subtag (lower-cased, before its
/// first `-`) is a docs language; else English. It reads no q-values, and a tag whose
/// primary subtag is no docs language (`zh-TW`, `nb-NO`) is passed over, as Node passes
/// it over. [`negotiate_docs_language`] reads the header as `ReaderLanguage.ts` does.
pub fn pick_docs_language(lang_param: Option<&str>, accept_language: Option<&str>) -> &'static str {
    let supported = |code: &str| SUPPORTED_DOCS_LANGUAGES.iter().find(|l| l.code == code);
    if let Some(lang) = lang_param.and_then(supported) {
        return lang.code;
    }
    for part in accept_language.unwrap_or("").split(',') {
        let code = part
            .split(';')
            .next()
            .unwrap_or("")
            .trim_matches(is_js_space)
            .to_lowercase();
        let primary = code.split('-').next().unwrap_or("");
        if let Some(lang) = supported(primary) {
            return lang.code;
        }
    }
    DEFAULT_DOCS_LANGUAGE
}

/// A request's `Accept-Language`, as Node reads `req.headers["accept-language"]`: each
/// one it was sent, joined with `", "`.
fn accept_language_of(headers: &HeaderMap) -> Option<String> {
    let values: Vec<&str> = headers
        .get_all(header::ACCEPT_LANGUAGE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .collect();
    (!values.is_empty()).then(|| values.join(", "))
}

// ============================================================================
// Navigation, Locales, Placeholders & Screenshot Manifest
// ============================================================================

/// A navigation link inside a docs sidebar group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocsNavLink {
    /// Display title (English key).
    pub title: String,
    /// Relative page URL (`/docs/<category>/<page>`).
    pub url: String,
    /// Guide boost flag for search ranking (`NavLink.isGuide`).
    #[serde(default)]
    pub is_guide: bool,
}

impl DocsNavLink {
    /// Returns `"<category>/<page>"` stripped of `/docs/`.
    pub fn page_key(&self) -> Option<&str> {
        self.url.strip_prefix("/docs/")
    }
}

/// A sidebar navigation group containing links.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocsNavGroup {
    /// Top-level section name.
    pub section: String,
    /// Group display title.
    pub title: String,
    /// Links in reading order.
    pub links: Vec<DocsNavLink>,
}

/// Screenshot manifest entry resolving `screen:<shot>` in locale or English fallback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenAsset {
    /// Public image path (e.g. `"/docs/static/screens/en/monitor.png"`).
    pub src: String,
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
}

/// Screenshot manifest mapping `shot_name -> (lang -> ScreenAsset)`.
#[derive(Debug, Clone, Default)]
pub struct DocsScreenManifest {
    /// Nested map: shot name -> locale code -> asset metadata.
    pub shots: HashMap<String, HashMap<String, ScreenAsset>>,
}

impl DocsScreenManifest {
    /// Resolves `shot` in `content_lang`, falling back to `"en"`.
    pub fn resolve(&self, shot: &str, content_lang: &str) -> Option<&ScreenAsset> {
        let by_lang = self.shots.get(shot)?;
        by_lang
            .get(content_lang)
            .or_else(|| by_lang.get(DEFAULT_DOCS_LANGUAGE))
    }
}

/// Runtime placeholder context for allow-listed `{{PLACEHOLDER}}` substitution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocsPlaceholderContext {
    /// Platform release version (e.g. `"18.7.0"` or `"1.0.0"` for dev).
    pub app_version: String,
    /// The instance's egress IP addresses as configured (`IP_WHITELIST`, comma-separated),
    /// drawn one a line for `{{IP_WHITELIST}}`.
    pub ip_whitelist: String,
    /// Generated CLI resource commands markdown table (`{{CLI_RESOURCE_COMMANDS}}`).
    pub cli_resource_commands: String,
    /// Generated Azure kept metrics markdown table (`{{AZURE_STREAM_KEPT_METRICS}}`).
    pub azure_stream_kept_metrics: String,
    /// Role permissions markdown tables (`{{PERMISSION_ROLE_TABLES}}`).
    pub role_permissions_table: String,
    /// Granular permissions markdown tables (`{{PERMISSION_GRANULAR_TABLES}}`).
    pub granular_permissions_table: String,
    /// Scope-exempt roles markdown (`{{PERMISSION_SCOPE_EXEMPT_ROLES}}`).
    pub scope_exempt_roles_table: String,
    /// Granular permission count (`{{PERMISSION_TOTAL_COUNT}}`).
    pub granular_permission_count: String,
    /// Permission group count (`{{PERMISSION_GROUP_COUNT}}`).
    pub permission_group_count: String,
    /// Role permission count (`{{PERMISSION_ROLE_COUNT}}`).
    pub role_permission_count: String,
}

impl Default for DocsPlaceholderContext {
    fn default() -> Self {
        Self {
            app_version: "18.7.0".to_string(),
            ip_whitelist: String::new(),
            cli_resource_commands: "| Command | Resource |\n| --- | --- |\n| `monitor` | Monitor |"
                .to_string(),
            azure_stream_kept_metrics:
                "| Metric | Unit |\n| --- | --- |\n| `Percentage CPU` | Percent |".to_string(),
            role_permissions_table: "| Role | Permissions |\n| --- | --- |\n| Owner | All |"
                .to_string(),
            granular_permissions_table:
                "| Permission | Key |\n| --- | --- |\n| Read Monitor | `ProjectMonitorRead` |"
                    .to_string(),
            scope_exempt_roles_table: "| Role |\n| --- |\n| Project Owner |".to_string(),
            granular_permission_count: "120".to_string(),
            permission_group_count: "20".to_string(),
            role_permission_count: "5".to_string(),
        }
    }
}

/// The major version as Placeholders.ts's MAJOR_VERSION_PATTERN, `^v?(\d+)\.\d+`, reads it.
fn terraform_major_version(version: &str) -> Option<&str> {
    let unprefixed = version.strip_prefix('v').unwrap_or(version);
    let digits = unprefixed.bytes().take_while(u8::is_ascii_digit).count();
    let minor = unprefixed[digits..].strip_prefix('.')?;
    (digits > 0 && minor.bytes().next().is_some_and(|b| b.is_ascii_digit()))
        .then(|| &unprefixed[..digits])
}

/// Placeholders.ts's RELEASE_VERSION_PATTERN, `^v?(\d+)\.(\d+)\.(\d+)$`, on the trimmed
/// version: its major and its three numbers, as written; `None` for no release or for the
/// development version 1.0.0.
fn release_numbers(version: &str) -> Option<(&str, &str)> {
    let trimmed = version.trim_matches(is_js_space);
    let plain = trimmed.strip_prefix('v').unwrap_or(trimmed);
    let numbers: Vec<&str> = plain.split('.').collect();
    let is_release = numbers.len() == 3
        && numbers
            .iter()
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        && plain != "1.0.0";
    is_release.then(|| (numbers[0], plain))
}

/// Common's ProbeImage.getTag, the version read as VersionUtil.parse reads it: a release's
/// three numbers (`18.3.0` for `v18.3.0` or `18.3.0+5`), `None` - the image's `release` tag
/// - for a pre-release, for no version, or for the development version 1.0.0.
fn release_image_tag(version: &str) -> Option<String> {
    // VersionUtil.normalize: trimmed, its first 100 characters, a leading v or V off.
    let bounded = js_prefix(version.trim_matches(is_js_space), 100);
    let normalized = bounded.strip_prefix(['v', 'V']).unwrap_or(bounded);
    // versionRegex: three numbers of 1 to 10 digits, a pre-release, a build.
    let (core, build) = normalized
        .split_once('+')
        .map_or((normalized, None), |(core, build)| (core, Some(build)));
    let identifiers = |text: &str| {
        text.split('.')
            .all(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
    };
    let numbers: Vec<&str> = core.split('.').collect();
    let is_release = !core.contains('-')
        && build.is_none_or(identifiers)
        && numbers.len() == 3
        && numbers
            .iter()
            .all(|n| (1..=10).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit()));
    let tag = numbers
        .iter()
        .map(|n| match n.trim_start_matches('0') {
            "" => "0",
            digits => digits,
        })
        .collect::<Vec<_>>()
        .join(".");
    (is_release && tag != "1.0.0").then_some(tag)
}

/// Placeholders.ts's getIpWhitelistMarkdown: each address of the comma-separated list as a
/// Markdown list item, `- No IP addresses configured.` when it names none.
fn ip_whitelist_markdown(list: &str) -> String {
    let lines: Vec<String> = list
        .split(',')
        .map(|ip| ip.trim_matches(is_js_space))
        .filter(|ip| !ip.is_empty())
        .map(|ip| format!("- {ip}"))
        .collect();
    if lines.is_empty() {
        "- No IP addresses configured.".to_string()
    } else {
        lines.join("\n")
    }
}

impl DocsPlaceholderContext {
    /// Fills in the placeholders Placeholders.ts's DocsPlaceholders.render fills in, each
    /// once and in its order, and leaves every other double-brace expression (such as
    /// `{{timestamp}}`) as it is. The Terraform and Crossplane versions are read from the
    /// app's version when MAJOR_VERSION_PATTERN reads it (getPlatformVersion; Node then
    /// tries package.json's version, which this host does not have), the image tags, the
    /// chart flag and the git ref from ProbeImage.getTag.
    ///
    /// Not ported yet (a follow-up): the permission tables, CLI commands and kept Azure
    /// metrics are given here drawn already, in one language; Node draws them for the
    /// page's language.
    pub fn render_placeholders(&self, markdown: &str) -> String {
        let platform = terraform_major_version(&self.app_version).map(|_| &*self.app_version);
        let major = platform.and_then(terraform_major_version);
        let major_str = major.unwrap_or("N").to_string();
        let tf_version = major.map_or_else(|| ">= 1.0".to_string(), |m| format!("~> {m}.0"));
        let release = platform.and_then(release_numbers);
        let tf_matching = release.map_or_else(
            || tf_version.clone(),
            |(major, plain)| format!(">= {major}.0, <= {plain}"),
        );
        let cp_version = release.map_or_else(|| "v<version>".to_string(), |(_, p)| format!("v{p}"));
        let tag = release_image_tag(&self.app_version);
        let chart_flag = tag
            .as_ref()
            .map_or_else(String::new, |t| format!(" --version {t}"));
        let git_ref = tag.clone().unwrap_or_else(|| "main".to_string());
        let image_tag = tag.unwrap_or_else(|| "release".to_string());
        let ip_whitelist = ip_whitelist_markdown(&self.ip_whitelist);

        let replacements: [(&str, &str); 18] = [
            ("{{TERRAFORM_PROVIDER_VERSION}}", &tf_version),
            ("{{TERRAFORM_PROVIDER_MATCHING}}", &tf_matching),
            ("{{TERRAFORM_PROVIDER_MAJOR}}", &major_str),
            ("{{CROSSPLANE_PROVIDER_VERSION}}", &cp_version),
            ("{{PROBE_IMAGE_TAG}}", &image_tag),
            ("{{RUNNER_IMAGE_TAG}}", &image_tag),
            ("{{RESOURCE_AI_AGENT_IMAGE_TAG}}", &image_tag),
            ("{{KUBERNETES_AGENT_CHART_VERSION_FLAG}}", &chart_flag),
            ("{{RELEASE_GIT_REF}}", &git_ref),
            ("{{IP_WHITELIST}}", &ip_whitelist),
            ("{{PERMISSION_ROLE_TABLES}}", &self.role_permissions_table),
            (
                "{{PERMISSION_GRANULAR_TABLES}}",
                &self.granular_permissions_table,
            ),
            (
                "{{PERMISSION_SCOPE_EXEMPT_ROLES}}",
                &self.scope_exempt_roles_table,
            ),
            ("{{PERMISSION_ROLE_COUNT}}", &self.role_permission_count),
            (
                "{{PERMISSION_TOTAL_COUNT}}",
                &self.granular_permission_count,
            ),
            ("{{CLI_RESOURCE_COMMANDS}}", &self.cli_resource_commands),
            (
                "{{AZURE_STREAM_KEPT_METRICS}}",
                &self.azure_stream_kept_metrics,
            ),
            ("{{PERMISSION_GROUP_COUNT}}", &self.permission_group_count),
        ];
        let mut result = markdown.to_string();
        for (token, value) in replacements {
            if result.contains(token) {
                result = result.replace(token, value);
            }
        }
        result
    }
}

/// UI locale strings for a docs language (loaded from `Docs/Locales/<lang>.json` or defaults).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocsLocaleStrings {
    /// UI labels (`calloutNote`, `calloutTip`, `notFoundTitle`, etc.).
    #[serde(default)]
    pub ui: HashMap<String, String>,
    /// Nav section titles.
    #[serde(default)]
    pub nav_sections: HashMap<String, String>,
    /// Nav group titles.
    #[serde(default)]
    pub nav_groups: HashMap<String, String>,
    /// Nav link titles.
    #[serde(default)]
    pub nav_links: HashMap<String, String>,
}

/// Each docs language's strings, from `directory` (`Docs/Locales/<lang>.json`); a
/// language whose file is missing or unreadable has none, and reads English's.
pub fn load_docs_locales(directory: &Path) -> HashMap<String, DocsLocaleStrings> {
    SUPPORTED_DOCS_LANGUAGES
        .iter()
        .filter_map(|language| {
            let file = directory.join(format!("{}.json", language.code));
            let raw = std::fs::read_to_string(file).ok()?;
            let strings = serde_json::from_str::<DocsLocaleStrings>(&raw).ok()?;
            Some((language.code.to_string(), strings))
        })
        .collect()
}

// ============================================================================
// Markdown Rendering, Callouts, Anchor Aliases, French NBSP & Link Localization
// ============================================================================

/// A heading extracted from markdown (`level`, `text`, `anchor`), as MarkdownHeadings.ts
/// reads it, with the languages of the code samples under it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedHeading {
    /// Heading depth (`1..=6`).
    pub level: u8,
    /// The heading as written, trimmed.
    pub text: String,
    /// Its anchor ([`slugify_markdown_heading`]).
    pub anchor: String,
    /// The languages of the code samples between this heading and the next, lower-cased.
    pub code: Vec<String>,
}

/// Unicode's alphabetic symbols that are no letters (General_Category `So`): the circled
/// and squared Latin letters, which `char::is_alphabetic` takes and `\p{L}` does not.
fn is_lettered_symbol(c: char) -> bool {
    matches!(
        c,
        '\u{24B6}'..='\u{24E9}'
            | '\u{1F130}'..='\u{1F149}'
            | '\u{1F150}'..='\u{1F169}'
            | '\u{1F170}'..='\u{1F189}'
    )
}

/// A heading's anchor from its text, as MarkdownSlugify.ts makes it: lower-cased, its
/// variation selectors dropped, its letters, numbers and marks of any script (`\p{L}`,
/// `\p{N}`, `\p{M}`: a Devanagari virama stays) and `_` kept, each run of white space
/// and `-` one `-` with none at either end, and everything else (a `/` too) dropped.
/// Two headings with the same words share one anchor, as they do in Node.
pub fn slugify_heading(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut dash = false;
    for ch in text.to_lowercase().chars() {
        if matches!(ch, '\u{FE00}'..='\u{FE0F}' | '\u{E0100}'..='\u{E01EF}') {
            continue;
        }
        if is_js_space(ch) || ch == '-' {
            dash = true;
        } else if ch == '_'
            || unicode_normalization::char::is_combining_mark(ch)
            || ch.is_numeric()
            || (ch.is_alphabetic() && !is_lettered_symbol(ch))
        {
            if dash && !out.is_empty() {
                out.push('-');
            }
            dash = false;
            out.push(ch);
        }
    }
    out
}

/// A heading's text with each Markdown link and image as its text, as
/// MarkdownSlugify.ts's `/!?\[([^\]]*)\]\([^)]*\)/g` leaves it.
fn links_as_text(markdown: &str) -> String {
    let mut out = String::with_capacity(markdown.len());
    let mut rest = markdown;
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        let link = after.find(']').and_then(|close| {
            let paren = after[close + 1..].strip_prefix('(')?.find(')')?;
            Some((close, close + 2 + paren + 1))
        });
        match link {
            Some((close, end)) => {
                let start = if rest[..open].ends_with('!') {
                    open - 1
                } else {
                    open
                };
                out.push_str(&rest[..start]);
                out.push_str(&after[..close]);
                rest = &after[end..];
            }
            None => {
                out.push_str(&rest[..=open]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Where the code span that opens at the start of `text` (a run of backticks) ends, as
/// marked reads one: at the next run of exactly as many backticks, after at least one
/// other character; else the run of backticks alone.
fn code_span_end(text: &str) -> usize {
    let run = text.bytes().take_while(|&b| b == b'`').count();
    let mut at = run + text[run..].chars().next().map_or(1, char::len_utf8);
    while let Some(found) = text.get(at..).and_then(|t| t.find('`')) {
        let start = at + found;
        let length = text[start..].bytes().take_while(|&b| b == b'`').count();
        if length == run {
            return start + length;
        }
        at = start + length;
    }
    run
}

/// A heading as written, without the HTML comments the docs renderer shows nothing of,
/// read as MarkdownSlugify.ts's withoutHtmlComments reads it: a comment in a code span
/// or after a backslash is text, as are marked's `<!-->` and `<!--->`.
fn without_html_comments(heading: &str) -> String {
    let mut out = String::with_capacity(heading.len());
    let mut at = 0;
    while let Some(ch) = heading[at..].chars().next() {
        let rest = &heading[at..];
        let end = match ch {
            '\\' => at + 1 + rest[1..].chars().next().map_or(0, char::len_utf8),
            '`' => at + code_span_end(rest),
            '<' if rest.starts_with("<!-->") => at + 5,
            '<' if rest.starts_with("<!--->") => at + 6,
            '<' if rest.starts_with("<!--") => match rest[4..].find("-->") {
                Some(close) => {
                    at += 4 + close + 3;
                    continue;
                }
                None => at + 1,
            },
            _ => at + ch.len_utf8(),
        };
        out.push_str(&heading[at..end]);
        at = end;
    }
    out
}

/// A heading's anchor from the heading as written in Markdown, as MarkdownSlugify.ts's
/// slugifyMarkdownHeading makes it: a link is its text, an HTML comment and an entity
/// (`&copy;`) are nothing, then [`slugify_heading`].
pub fn slugify_markdown_heading(heading: &str) -> String {
    let text = without_html_comments(&links_as_text(heading));
    let mut kept = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(amp) = rest.find('&') {
        kept.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let name = after.strip_prefix('#').unwrap_or(after);
        let word = name
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
            .count();
        rest = if word > 0 && name[word..].starts_with(';') {
            &name[word + 1..]
        } else {
            after
        };
    }
    kept.push_str(rest);
    slugify_heading(&kept)
}

/// A fence line as MarkdownHeadings.ts's FENCE reads it, `^ {0,3}(`{3,}|~{3,})(.*)$`:
/// its character, the length of its run and the rest of the line.
fn fence_of(line: &str) -> Option<(u8, usize, &str)> {
    let indent = line.bytes().take_while(|&b| b == b' ').count();
    let rest = &line[indent..];
    let marker = *rest
        .as_bytes()
        .first()
        .filter(|&&b| b == b'`' || b == b'~')?;
    let run = rest.bytes().take_while(|&b| b == marker).count();
    let info = &rest[run..];
    (indent <= 3 && run >= 3 && !info.contains(['\r', '\u{2028}', '\u{2029}']))
        .then_some((marker, run, info))
}

/// A heading line as MarkdownHeadings.ts's HEADING reads it, `^(#{1,6})[ \t](.+)$`: its
/// level and its text.
fn heading_of(line: &str) -> Option<(usize, &str)> {
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    let text = line[hashes..].strip_prefix([' ', '\t'])?;
    ((1..=6).contains(&hashes)
        && !text.is_empty()
        && !text.contains(['\r', '\u{2028}', '\u{2029}']))
    .then_some((hashes, text))
}

/// A page's headings, in order, outside fenced code, as MarkdownHeadings.ts's
/// readMarkdownHeadings reads them: a heading starts its line; a fence closes only with
/// its own character, at least as long as it opened; and each fence that opens after a
/// heading adds its language to that heading's `code`.
pub fn read_markdown_headings(markdown: &str) -> Vec<ExtractedHeading> {
    let mut headings: Vec<ExtractedHeading> = Vec::new();
    let mut fence: Option<(u8, usize)> = None;
    for line in markdown.split('\n') {
        if let Some((marker, run, info)) = fence_of(line) {
            match fence {
                None => {
                    fence = Some((marker, run));
                    let language = info
                        .trim_matches(is_js_space)
                        .split(is_js_space)
                        .next()
                        .unwrap_or("")
                        .to_lowercase();
                    if let Some(last) = headings.last_mut() {
                        last.code.push(language);
                    }
                }
                Some((open, length)) if open == marker && run >= length => fence = None,
                Some(_) => {}
            }
            continue;
        }
        if fence.is_some() {
            continue;
        }
        if let Some((level, text)) = heading_of(line) {
            let text = text.trim_matches(is_js_space);
            headings.push(ExtractedHeading {
                level: level as u8,
                text: text.to_string(),
                anchor: slugify_markdown_heading(text),
                code: Vec::new(),
            });
        }
    }
    headings
}

/// Pair mapping a translated heading's anchor to its English counterpart's anchor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocsAnchorAlias {
    /// Anchor of the heading in the translated markdown.
    pub anchor: String,
    /// Anchor of the English heading at the same structural position.
    pub english_anchor: String,
}

/// Computes English anchor aliases when the translated page has the exact same heading shape
/// as the English page (MarkdownHeadings.ts getMarkdownHeadingShape: each heading's level
/// with the languages of its code samples). Returns empty vec on shape mismatch.
pub fn get_english_anchor_aliases(
    english_markdown: &str,
    translated_markdown: &str,
) -> Vec<DocsAnchorAlias> {
    let english = read_markdown_headings(english_markdown);
    let translated = read_markdown_headings(translated_markdown);
    if english.is_empty() || english.len() != translated.len() {
        return Vec::new();
    }
    let same_shape = english
        .iter()
        .zip(translated.iter())
        .all(|(e, t)| e.level == t.level && e.code == t.code);
    if !same_shape {
        return Vec::new();
    }
    translated
        .into_iter()
        .zip(english)
        .map(|(t, e)| DocsAnchorAlias {
            anchor: t.anchor,
            english_anchor: e.anchor,
        })
        .collect()
}

/// Injects `data-english-anchor="..."` and `<span id="<english>" class="docs-heading__alias" aria-hidden="true"></span>`
/// onto rendered headings in `html`, avoiding duplicate IDs.
pub fn add_english_anchor_aliases(html: &str, aliases: &[DocsAnchorAlias]) -> String {
    if aliases.is_empty() {
        return html.to_string();
    }
    // RENDERED_ID, /\sid="([^"]*)"/g: every id after white space is the page's.
    let mut used_ids: HashSet<String> = HashSet::new();
    let mut scan = html;
    while let Some(idx) = scan.find("id=\"") {
        let after = &scan[idx + 4..];
        let Some(end) = after.find('"') else {
            break;
        };
        if scan[..idx].chars().next_back().is_some_and(is_js_space) {
            used_ids.insert(after[..end].to_string());
            scan = &after[end + 1..];
        } else {
            scan = &scan[idx + 1..];
        }
    }

    let mut out = String::with_capacity(html.len() + aliases.len() * 64);
    let mut rest = html;
    let mut next_alias = 0usize;

    while let Some(pos) = rest.find("<h") {
        out.push_str(&rest[..pos]);
        let after_h = &rest[pos + 2..];
        let Some(level_ch) = after_h.chars().next().filter(|c| ('1'..='6').contains(c)) else {
            out.push_str("<h");
            rest = after_h;
            continue;
        };
        let expected_prefix = format!("<h{level_ch} id=\"");
        if !rest[pos..].starts_with(&expected_prefix) {
            out.push_str("<h");
            rest = after_h;
            continue;
        }
        let after_id = &rest[pos + expected_prefix.len()..];
        let Some(id_end) = after_id.find('"') else {
            out.push_str(&rest[pos..]);
            return out;
        };
        let anchor = &after_id[..id_end];
        let expected_tail = format!("\" class=\"docs-heading docs-h{level_ch}\">");
        if !after_id[id_end..].starts_with(&expected_tail) {
            out.push_str("<h");
            rest = after_h;
            continue;
        }
        let full_tag_len = expected_prefix.len() + id_end + expected_tail.len();
        let original_tag = &rest[pos..pos + full_tag_len];

        let mut at = next_alias;
        while at < aliases.len() && aliases[at].anchor != anchor {
            at += 1;
        }
        if at >= aliases.len() {
            out.push_str(original_tag);
            rest = &rest[pos + full_tag_len..];
            continue;
        }
        // AnchorAliases.ts: the pair is taken, whether or not it has an English anchor.
        next_alias = at + 1;
        if aliases[at].english_anchor.is_empty() {
            out.push_str(original_tag);
            rest = &rest[pos + full_tag_len..];
            continue;
        }
        let english_anchor = &aliases[at].english_anchor;
        out.push_str(&format!(
            "<h{level_ch} id=\"{anchor}\" data-english-anchor=\"{english_anchor}\" class=\"docs-heading docs-h{level_ch}\">"
        ));
        if english_anchor != anchor && !used_ids.contains(english_anchor) {
            used_ids.insert(english_anchor.clone());
            out.push_str(&format!(
                "<span id=\"{english_anchor}\" class=\"docs-heading__alias\" aria-hidden=\"true\"></span>"
            ));
        }
        rest = &rest[pos + full_tag_len..];
    }
    out.push_str(rest);
    out
}

/// Applies French typographic no-break spaces (`\u{202F}` before `;`, `!`, `?`; `\u{00A0}`
/// before `:` and `»` and after `«`) to the text of a page's HTML, never in a tag or inside
/// `<code>`/`<pre>`, as NoBreakSpaces.ts's withFrenchSpacingInHtml sets a French page; a
/// `<` that no `>` closes is text, as it is there.
///
/// Not ported yet (a follow-up): Node sets a space only between a word and its mark
/// (`BEFORE_A_MARK`/`AFTER_A_MARK`, so "Essayez !, @" keeps its space), makes a run of
/// spaces one no-break space, also leaves `kbd`, `samp`, `script`, `style`, `textarea` and
/// comments as written, and reads `<` as a tag only before a letter or `/`.
pub fn apply_french_nbsp_in_html(html: &str) -> String {
    let mut out = String::with_capacity(html.len() + 32);
    let mut code_depth = 0usize;
    let mut pre_depth = 0usize;
    let mut rest = html;
    while !rest.is_empty() {
        let tag_len = rest
            .starts_with('<')
            .then(|| rest.find('>'))
            .flatten()
            .map(|close| close + 1);
        if let Some(len) = tag_len {
            let lower = rest[..len].to_ascii_lowercase();
            if lower.starts_with("<code") {
                code_depth += 1;
            } else if lower.starts_with("</code") {
                code_depth = code_depth.saturating_sub(1);
            } else if lower.starts_with("<pre") {
                pre_depth += 1;
            } else if lower.starts_with("</pre") {
                pre_depth = pre_depth.saturating_sub(1);
            }
            out.push_str(&rest[..len]);
            rest = &rest[len..];
            continue;
        }
        let text_len = rest
            .char_indices()
            .skip(1)
            .find(|&(_, c)| c == '<')
            .map_or(rest.len(), |(at, _)| at);
        let segment = &rest[..text_len];
        if code_depth == 0 && pre_depth == 0 {
            out.push_str(
                &segment
                    .replace(" ;", "\u{202F};")
                    .replace(" !", "\u{202F}!")
                    .replace(" ?", "\u{202F}?")
                    .replace(" :", "\u{00A0}:")
                    .replace(" \u{00BB}", "\u{00A0}\u{00BB}")
                    .replace("\u{00AB} ", "\u{00AB}\u{00A0}"),
            );
        } else {
            out.push_str(segment);
        }
        rest = &rest[text_len..];
    }
    out
}

/// Strips the first line (H1 page title rendered in header chrome) from docs markdown.
pub fn strip_leading_h1_line(markdown: &str) -> String {
    match markdown.split_once('\n') {
        Some((_, rest)) => rest.to_string(),
        None => String::new(),
    }
}

/// Rewrites a link to a docs page written without a language, `/docs/<category>/<page>`
/// (a `/` after it, and a `?query` or `#anchor`, allowed), to the page in `lang`, as
/// Render.ts's parseDocsPageHref reads one: each name letters, digits and `-`, from a
/// letter or a digit, the first neither a docs language nor `static`, `as-markdown`,
/// `llms.txt` or `llms-full.txt`. Any other link is left as written.
pub fn localize_docs_href(href: &str, lang: &str) -> String {
    let Some(rest) = href.strip_prefix("/docs/") else {
        return href.to_string();
    };
    let (path, suffix) = rest.split_at(rest.find(['?', '#']).unwrap_or(rest.len()));
    let path = path.strip_suffix('/').unwrap_or(path);
    let is_name = |name: &str| {
        name.bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric())
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    let Some((category, page)) = path.split_once('/') else {
        return href.to_string();
    };
    if !is_name(category)
        || !is_name(page)
        || is_supported_docs_language(category)
        || matches!(
            category.to_ascii_lowercase().as_str(),
            "static" | "as-markdown" | "llms.txt" | "llms-full.txt"
        )
    {
        return href.to_string();
    }
    let resolved_lang = if is_supported_docs_language(lang) {
        lang
    } else {
        DEFAULT_DOCS_LANGUAGE
    };
    format!("/docs/{resolved_lang}/{category}/{page}{suffix}")
}

/// Expands `screen:<shot>` image addresses inside raw markdown (for `/docs/as-markdown/*`
/// and `llms-full.txt`) as DocsScreenFiles.ts's withScreenAddresses does: each
/// `](<white space>screen:<name>` - a name of lower-case words joined by `-` - becomes `](`
/// and the shot's picture in `content_lang`, or in English when it is not drawn in it; the
/// rest of the image (its title, its `)`) stays, and a shot with no picture keeps its
/// address.
pub fn expand_screen_addresses_in_markdown(
    markdown: &str,
    content_lang: &str,
    screens: &DocsScreenManifest,
) -> String {
    let mut out = String::with_capacity(markdown.len());
    let mut rest = markdown;
    while let Some(pos) = rest.find("](") {
        let after = &rest[pos + 2..];
        let spaced = after.trim_start_matches(is_js_space);
        let shot = spaced
            .strip_prefix("screen:")
            .map(|named| &named[..screen_name_length(named)])
            .filter(|name| !name.is_empty())
            .and_then(|name| Some((name, screens.resolve(name, content_lang)?)));
        match shot {
            Some((name, asset)) => {
                out.push_str(&rest[..pos]);
                out.push_str("](");
                out.push_str(&asset.src);
                rest = &spaced["screen:".len() + name.len()..];
            }
            None => {
                out.push_str(&rest[..pos + 2]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// How long the shot's name at the start of `text` is, as DocsScreenFiles.ts's
/// `[a-z0-9]+(?:-[a-z0-9]+)*` reads it: 0 when there is none.
fn screen_name_length(text: &str) -> usize {
    let word = |at: usize| {
        text[at..]
            .bytes()
            .take_while(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            .count()
    };
    let mut length = word(0);
    while length > 0 && text[length..].starts_with('-') && word(length + 1) > 0 {
        length += 1 + word(length + 1);
    }
    length
}

/// The UI string a callout's label is drawn with (Render.ts LABEL_KEYS) and its English
/// default (MarkdownDocsExtensions.ts DOCS_CALLOUT_LABELS); `None` for no callout kind.
fn callout_label_keys(kind: &str) -> Option<(&'static str, &'static str)> {
    Some(match kind {
        "note" => ("calloutNote", "Note"),
        "tip" => ("calloutTip", "Tip"),
        "info" => ("calloutInfo", "Info"),
        "important" => ("calloutImportant", "Important"),
        "warning" => ("calloutWarning", "Warning"),
        "caution" => ("calloutCaution", "Caution"),
        "danger" => ("calloutDanger", "Danger"),
        "details" => ("detailsSummary", "Details"),
        _ => return None,
    })
}

/// `> [!KIND]` alerts as callouts, each labelled in the language the page is written in
/// (Render.ts: `ui.<key>` of the content language, English when it has none).
///
/// Not ported yet (a follow-up): MarkdownDocsExtensions.ts's `:::` callouts, a callout's
/// title, its icon and head/body markup, and its body drawn as Markdown (here it is one
/// escaped paragraph).
fn preprocess_callouts(markdown: &str, locale: Option<&DocsLocaleStrings>) -> String {
    let mut out = String::with_capacity(markdown.len() + 64);
    let mut lines = markdown.lines().peekable();
    while let Some(line) = lines.next() {
        let trimmed = line.trim_start();
        let callout = trimmed.strip_prefix("> [!").and_then(|after_gt| {
            let end_bracket = after_gt.find(']')?;
            let kind = after_gt[..end_bracket].trim().to_ascii_lowercase();
            let (ui_key, fallback) = callout_label_keys(&kind)?;
            Some((kind, ui_key, fallback, after_gt[end_bracket + 1..].trim()))
        });
        let Some((kind, ui_key, fallback, trailing)) = callout else {
            out.push_str(line);
            out.push('\n');
            continue;
        };
        let label = locale
            .and_then(|l| l.ui.get(ui_key))
            .filter(|s| !s.is_empty())
            .map_or(fallback, String::as_str);
        let mut body_lines = Vec::new();
        if !trailing.is_empty() {
            body_lines.push(trailing.to_string());
        }
        while let Some(stripped) = lines
            .peek()
            .and_then(|next_line| next_line.trim_start().strip_prefix('>'))
        {
            body_lines.push(stripped.trim_start().to_string());
            lines.next();
        }
        out.push_str(&format!(
            "<div class=\"docs-callout docs-callout--{kind}\"><span class=\"docs-callout__label\" data-docs-label=\"{kind}\">{}</span><p>{}</p></div>\n\n",
            escape_html(label),
            escape_html(&body_lines.join(" "))
        ));
    }
    out
}

/// Renders docs markdown to localized HTML:
/// - Strips line 1 H1,
/// - Applies allow-listed `{{PLACEHOLDER}}` substitution ONLY,
/// - Renders GitHub-flavored Markdown via `pulldown-cmark` with heading slugs (`class="docs-heading docs-hN"`),
/// - Localized callouts (`note/tip/info/important/warning/caution/danger/details`),
/// - Resolves `screen:<shot>` images from `screens`,
/// - Localizes in-content `/docs/...` links to `lang`,
/// - Applies French NBSP typography when `content_lang == "fr"`,
/// - Injects English anchor aliases when `english_markdown` is provided for a translated page.
pub fn render_docs_markdown(
    raw_markdown: &str,
    lang: &str,
    content_lang: &str,
    placeholders: &DocsPlaceholderContext,
    screens: &DocsScreenManifest,
    locale_strings: Option<&DocsLocaleStrings>,
    english_raw_markdown: Option<&str>,
) -> String {
    let stripped = strip_leading_h1_line(raw_markdown);
    let substituted = placeholders.render_placeholders(&stripped);
    let preprocessed = preprocess_callouts(&substituted, locale_strings);

    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);

    let parser = Parser::new_ext(&preprocessed, options);
    let mut html_out = String::with_capacity(preprocessed.len() * 2);

    let mut in_heading: Option<u8> = None;
    let mut heading_text = String::new();
    let mut heading_inner_html = String::new();
    let mut in_image: Option<(String, String)> = None;
    let mut image_alt = String::new();

    for event in parser {
        if let Some(level) = in_heading {
            match event {
                Event::End(TagEnd::Heading(_)) => {
                    // Markdown.ts renderer.heading: the heading's own Markdown in a
                    // docs-heading__text span, and a "#" link to its anchor on h2 to h4.
                    let anchor = slugify_heading(&heading_text);
                    let anchor_link = if (2..=4).contains(&level) {
                        format!(
                            "<a class=\"docs-anchor\" href=\"#{anchor}\" aria-hidden=\"true\" tabindex=\"-1\">#</a>"
                        )
                    } else {
                        String::new()
                    };
                    html_out.push_str(&format!(
                        "<h{level} id=\"{anchor}\" class=\"docs-heading docs-h{level}\"><span class=\"docs-heading__text\">{heading_inner_html}</span>{anchor_link}</h{level}>\n"
                    ));
                    in_heading = None;
                    heading_text.clear();
                    heading_inner_html.clear();
                }
                Event::Text(t) => {
                    heading_text.push_str(&t);
                    heading_inner_html.push_str(&escape_html(&t));
                }
                Event::Code(c) => {
                    heading_text.push_str(&c);
                    heading_inner_html.push_str("<code>");
                    heading_inner_html.push_str(&escape_html(&c));
                    heading_inner_html.push_str("</code>");
                }
                Event::SoftBreak | Event::HardBreak => {
                    heading_text.push(' ');
                    heading_inner_html.push(' ');
                }
                // A picture in a heading is left out, as it always was here.
                Event::Start(Tag::Image { .. }) | Event::End(TagEnd::Image) => {}
                Event::Start(Tag::Link {
                    link_type,
                    dest_url,
                    title,
                    id,
                }) => {
                    let localized = localize_docs_href(&dest_url, lang);
                    pulldown_cmark::html::push_html(
                        &mut heading_inner_html,
                        std::iter::once(Event::Start(Tag::Link {
                            link_type,
                            dest_url: localized.into(),
                            title,
                            id,
                        })),
                    );
                }
                // Emphasis, strong, struck-out text, links' ends, inline HTML: as drawn.
                other => {
                    pulldown_cmark::html::push_html(
                        &mut heading_inner_html,
                        std::iter::once(other),
                    );
                }
            }
            continue;
        }

        if let Some((dest, title)) = in_image.take() {
            match event {
                Event::End(TagEnd::Image) => {
                    if let Some(shot) = dest.strip_prefix("screen:") {
                        if let Some(asset) = screens.resolve(shot, content_lang) {
                            let title_attr = if title.is_empty() {
                                String::new()
                            } else {
                                format!(" title=\"{}\"", escape_html(&title))
                            };
                            html_out.push_str(&format!(
                                "<img src=\"{}\" alt=\"{}\"{title_attr} width=\"{}\" height=\"{}\" class=\"docs-image docs-screen\" loading=\"lazy\" decoding=\"async\" />",
                                escape_html(&asset.src),
                                escape_html(&image_alt),
                                asset.width,
                                asset.height
                            ));
                        } else {
                            html_out.push_str(&escape_html(&image_alt));
                        }
                    } else {
                        let title_attr = if title.is_empty() {
                            String::new()
                        } else {
                            format!(" title=\"{}\"", escape_html(&title))
                        };
                        html_out.push_str(&format!(
                            "<img src=\"{}\" alt=\"{}\"{title_attr} class=\"docs-image\" loading=\"lazy\" decoding=\"async\" />",
                            escape_html(&dest),
                            escape_html(&image_alt)
                        ));
                    }
                    image_alt.clear();
                }
                Event::Text(t) | Event::Code(t) => {
                    image_alt.push_str(&t);
                    in_image = Some((dest, title));
                }
                _ => {
                    in_image = Some((dest, title));
                }
            }
            continue;
        }

        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                let num = match level {
                    HeadingLevel::H1 => 1,
                    HeadingLevel::H2 => 2,
                    HeadingLevel::H3 => 3,
                    HeadingLevel::H4 => 4,
                    HeadingLevel::H5 => 5,
                    HeadingLevel::H6 => 6,
                };
                in_heading = Some(num);
                heading_text.clear();
                heading_inner_html.clear();
            }
            Event::Start(Tag::Image {
                dest_url, title, ..
            }) => {
                in_image = Some((dest_url.to_string(), title.to_string()));
                image_alt.clear();
            }
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                title,
                id,
            }) => {
                let localized = localize_docs_href(&dest_url, lang);
                let single = [Event::Start(Tag::Link {
                    link_type,
                    dest_url: localized.into(),
                    title,
                    id,
                })];
                pulldown_cmark::html::push_html(&mut html_out, single.into_iter());
            }
            other => {
                pulldown_cmark::html::push_html(&mut html_out, std::iter::once(other));
            }
        }
    }

    if content_lang != DEFAULT_DOCS_LANGUAGE {
        if let Some(en_raw) = english_raw_markdown {
            let en_stripped = placeholders.render_placeholders(&strip_leading_h1_line(en_raw));
            let aliases = get_english_anchor_aliases(&en_stripped, &substituted);
            html_out = add_english_anchor_aliases(&html_out, &aliases);
        }
    }

    if content_lang == "fr" {
        html_out = apply_french_nbsp_in_html(&html_out);
    }

    html_out
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

// ============================================================================
// Permanent 301 Redirect Table (All 9 Rules — HTML & as-markdown, with/without :lang)
// ============================================================================

/// Resolves all 9 permanent `301` redirect rules for both `/docs` and `/docs/as-markdown`,
/// with and without `:lang` prefix. Returns `Some(target_path)` when a 301 redirect applies.
pub fn resolve_docs_permanent_redirect(path: &str) -> Option<String> {
    // 1. Legacy zh -> zh-CN redirects
    if path == "/docs/zh" {
        return Some("/docs/zh-CN".to_string());
    }
    if let Some(rest) = path.strip_prefix("/docs/zh/") {
        return Some(format!("/docs/zh-CN/{rest}"));
    }
    if let Some(rest) = path.strip_prefix("/docs/as-markdown/zh/") {
        return Some(format!("/docs/as-markdown/zh-CN/{rest}"));
    }

    // 2..8. Exact category/page legacy moves
    const EXACT_MOVES: &[(&str, &str)] = &[
        (
            "self-hosted/integration-network-access",
            "integrations/index",
        ),
        ("ai/sentinel", "ai/ai-sre"),
        ("monitor/snmp-monitor", "monitor/network-device-monitor"),
        ("telemetry/real-user-monitoring", "rum/index"),
        ("runbooks/credentials", "ai/infrastructure-ai-agents"),
        ("incidents/forms", "forms/index"),
        ("monitor/monitor", "monitor/create-monitor"),
    ];

    let (is_markdown, remainder) = if let Some(r) = path.strip_prefix("/docs/as-markdown/") {
        (true, r)
    } else {
        let r = path.strip_prefix("/docs/")?;
        (false, r)
    };

    let (lang_opt, sub_path) = match remainder.split_once('/') {
        Some((first, rest)) if is_supported_docs_language(first) => (Some(first), rest),
        _ => (None, remainder),
    };

    // Index.ts registers four of the old Markdown addresses as
    // /docs/as-markdown/:lang/<old page> without asking whether :lang is a docs
    // language: whatever name comes first, it is kept in the redirect.
    const ANY_NAME_MARKDOWN_MOVES: &[&str] = &[
        "ai/sentinel",
        "monitor/snmp-monitor",
        "telemetry/real-user-monitoring",
        "incidents/forms",
    ];
    if let (true, None, Some((first, rest))) = (is_markdown, lang_opt, remainder.split_once('/')) {
        if let Some(&(_, to)) = EXACT_MOVES
            .iter()
            .find(|(from, _)| *from == rest && ANY_NAME_MARKDOWN_MOVES.contains(from))
        {
            return Some(format!("/docs/as-markdown/{first}/{to}"));
        }
    }

    // 9. copilot & copilot/* -> ai/ai-agent
    if sub_path == "copilot" || sub_path.starts_with("copilot/") {
        return Some(match (is_markdown, lang_opt) {
            (true, Some(lang)) => format!("/docs/as-markdown/{lang}/ai/ai-agent"),
            (true, None) => "/docs/as-markdown/ai/ai-agent".to_string(),
            (false, Some(lang)) => format!("/docs/{lang}/ai/ai-agent"),
            (false, None) => "/docs/en/ai/ai-agent".to_string(),
        });
    }

    for &(from, to) in EXACT_MOVES {
        if sub_path == from {
            return Some(match (is_markdown, lang_opt) {
                (true, Some(lang)) => format!("/docs/as-markdown/{lang}/{to}"),
                (true, None) => {
                    if from == "self-hosted/integration-network-access" {
                        format!("/docs/as-markdown/{DEFAULT_DOCS_LANGUAGE}/{to}")
                    } else {
                        format!("/docs/as-markdown/{to}")
                    }
                }
                (false, Some(lang)) => format!("/docs/{lang}/{to}"),
                (false, None) => format!("/docs/{DEFAULT_DOCS_LANGUAGE}/{to}"),
            });
        }
    }

    None
}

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

/// Glossary entry returned by `/docs/glossary/:lang.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocsGlossaryEntry {
    /// Shared English anchor ID across all 17 locales.
    pub id: String,
    /// Localized term title.
    pub term: String,
    /// Definition text.
    pub definition: String,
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
struct IndexedSection {
    heading: String,
    anchor: String,
    text: String,
    tokens: HashSet<String>,
    heading_tokens: HashSet<String>,
}

#[derive(Debug, Clone)]
struct IndexedPage {
    page_key: String,
    title: String,
    group: String,
    is_guide: bool,
    summary: String,
    full_text: String,
    title_tokens: HashSet<String>,
    group_tokens: HashSet<String>,
    summary_tokens: HashSet<String>,
    headings_tokens: HashSet<String>,
    text_tokens: HashSet<String>,
    sections: Vec<IndexedSection>,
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
            let tokens: HashSet<String> = tokenize_search_words(&text).into_iter().collect();
            IndexedSection {
                heading,
                anchor,
                text,
                tokens,
                heading_tokens,
            }
        })
        .collect();

    (summary, indexed)
}

/// Per-language full-text search index over all docs pages and `h2`/`h3` sections.
#[derive(Debug, Clone, Default)]
pub struct DocsLanguageSearchIndex {
    pages: Vec<IndexedPage>,
    vocabulary: Vec<String>,
}

impl DocsLanguageSearchIndex {
    /// Builds a search index for a set of `(nav_link, group_title, markdown)` tuples.
    pub fn build(entries: &[(&DocsNavLink, &str, String)]) -> Self {
        let mut pages = Vec::with_capacity(entries.len());
        let mut vocab_set = HashSet::new();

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
                full_parts.push(s.heading.clone());
                full_parts.push(s.text.clone());
            }
            let full_text = full_parts.join(" ");
            let text_tokens: HashSet<String> =
                tokenize_search_words(&full_text).into_iter().collect();

            vocab_set.extend(title_tokens.iter().cloned());
            vocab_set.extend(group_tokens.iter().cloned());
            vocab_set.extend(summary_tokens.iter().cloned());
            vocab_set.extend(headings_tokens.iter().cloned());
            vocab_set.extend(text_tokens.iter().cloned());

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
                text_tokens,
                sections,
            });
        }

        let mut vocabulary: Vec<String> = vocab_set.into_iter().collect();
        vocabulary.sort();
        Self { pages, vocabulary }
    }

    /// Executes full-text search with `DocsSearch.ts`'s field weights, typo tolerance,
    /// prefix matching, synonyms, question-word stripping, guide boost, and max 3 hits/page.
    ///
    /// A smaller ranking than Node's, which reads Ask AI's index (AIDocsReader): not yet
    /// ported (a follow-up) are its per-word IDF weights, section-length normalisation,
    /// word folding and stemming, each language's own synonyms and question words (only
    /// English synonyms and a few question words are here), hyphenated words, and its
    /// question handling (#8334, #8698). Results can come in another order than Node's.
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

        // Resolve each query word into weighted (vocab_term, match_weight) alternatives
        let mut resolved_words: Vec<Vec<(String, f64)>> = Vec::with_capacity(query_words.len());
        for word in &query_words {
            let mut alts: Vec<(String, f64)> = Vec::new();
            let syns = synonyms_for(word);
            let exact_weight = if syns.is_empty() { 1.0 } else { 0.3 };

            if self.vocabulary.binary_search(word).is_ok() {
                alts.push((word.clone(), exact_weight));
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
            // Prefix matches ("kube" -> "kubernetes")
            if word.chars().count() >= 3 {
                let prefix_weight = if alts.is_empty() { 0.7 } else { 0.3 };
                for cand in self
                    .vocabulary
                    .iter()
                    .filter(|v| v.starts_with(word.as_str()) && v.as_str() != word.as_str())
                    .take(12)
                {
                    alts.push((cand.clone(), prefix_weight));
                }
            }
            // Typo edit-distance tolerance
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
                for (dist, cand) in typos.into_iter().take(6) {
                    let w = if dist == 1 { 0.75 } else { 0.5 };
                    alts.push((cand.clone(), w));
                }
            }
            resolved_words.push(alts);
        }

        // Exact weights from DocsSearch.ts
        const PAGE_TITLE_W: f64 = 10.0;
        const SECTION_TITLE_W: f64 = 8.0;
        const SUMMARY_W: f64 = 3.0;
        const HEADINGS_W: f64 = 3.0;
        const GROUP_W: f64 = 2.0;
        const PAGE_TITLE_FOR_SECTION_W: f64 = 2.0;
        const SECTION_TEXT_W: f64 = 3.0;
        const PAGE_TEXT_W: f64 = 1.5;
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
                    let mut field_score = 0.0;
                    if page.title_tokens.contains(term) {
                        field_score += PAGE_TITLE_W;
                    }
                    if page.summary_tokens.contains(term) {
                        field_score += SUMMARY_W;
                    }
                    if page.headings_tokens.contains(term) {
                        field_score += HEADINGS_W;
                    }
                    if page.group_tokens.contains(term) {
                        field_score += GROUP_W;
                    }
                    if page.text_tokens.contains(term) {
                        field_score += PAGE_TEXT_W;
                    }
                    let total = field_score * mw;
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
                        let mut field_score = 0.0;
                        if sec.heading_tokens.contains(term) {
                            field_score += SECTION_TITLE_W;
                        }
                        if sec.tokens.contains(term) {
                            field_score += SECTION_TEXT_W;
                        }
                        if page.title_tokens.contains(term) {
                            field_score += PAGE_TITLE_FOR_SECTION_W;
                        }
                        let total = field_score * mw;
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

// ============================================================================
// Feedback & Found-Nothing Reporting (2 KiB cap, gzip inflation, PII scrubbing)
// ============================================================================

/// Scrubs emails, URLs, hostnames, and numbers from a failed search query and truncates to 40 chars.
pub fn scrub_search_query_pii(raw: &str) -> String {
    let mut kept = Vec::new();
    for token in raw.split_whitespace() {
        let lower = token.to_ascii_lowercase();
        let is_email = token.contains('@');
        let is_url = lower.starts_with("http://")
            || lower.starts_with("https://")
            || lower.starts_with("www.");
        let is_hostname = token.contains('.') && !token.ends_with('.') && !token.starts_with('.');
        let has_digit = token.chars().any(|c| c.is_ascii_digit());
        if is_email || is_url || is_hostname || has_digit {
            continue;
        }
        kept.push(token);
    }
    let joined = kept.join(" ");
    joined.chars().take(40).collect()
}

/// Validated feedback payload from `POST /docs/feedback`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocsFeedbackAnswer {
    /// Page path (`category/page`) listed in `DocsNav`.
    pub page: String,
    /// `true` for Yes, `false` for No.
    pub is_helpful: bool,
    /// Optional reason for No (`unclear`, `missing`, `wrong`, `not_found`).
    pub reason: Option<String>,
    /// Docs language code.
    pub language: String,
}

/// Validated search-found-nothing payload from `POST /docs/search/found-nothing`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocsSearchFoundNothing {
    /// PII-scrubbed query (max 40 chars).
    pub scrubbed_query: String,
    /// Original query length before scrubbing.
    pub query_length: usize,
    /// Docs language code.
    pub language: String,
}

/// Decodes a request body enforcing the strict `2 KiB` cap BEFORE and AFTER gzip inflation.
pub fn read_bounded_report_body(headers: &HeaderMap, raw: &[u8]) -> Result<Vec<u8>, StatusCode> {
    if raw.len() > DOCS_REPORT_MAX_BODY_BYTES {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let is_gzip = headers
        .get(header::CONTENT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("gzip"));
    if !is_gzip {
        return Ok(raw.to_vec());
    }
    let decoder = GzDecoder::new(raw);
    let mut inflated = Vec::new();
    let mut limited = decoder.take((DOCS_REPORT_MAX_BODY_BYTES + 1) as u64);
    limited
        .read_to_end(&mut inflated)
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    if inflated.len() > DOCS_REPORT_MAX_BODY_BYTES {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    Ok(inflated)
}

// ============================================================================
// Docs Content Store, Page Cache & Axum Router
// ============================================================================

/// Source of docs markdown files (supports filesystem `Content/<lang>/<category>/<page>.md`
/// and/or in-memory overlay pages for standalone tests).
#[derive(Debug, Clone, Default)]
pub struct DocsContentStore {
    /// Optional filesystem root (`packages/App/FeatureSet/Docs/Content`).
    pub content_root: Option<PathBuf>,
    /// Optional static assets root (`packages/App/FeatureSet/Docs/Static`).
    pub static_root: Option<PathBuf>,
    /// Optional in-memory markdown map keyed by `(lang, "category/page")`.
    pub memory_pages: HashMap<(String, String), String>,
}

impl DocsContentStore {
    /// Reads markdown for `(lang, page_key)`, falling back to English when untranslated.
    /// Returns `(markdown, actual_content_lang)`.
    ///
    /// Node joins the key into the file's path as it comes (Index.ts readContent), and a
    /// decoded address may hold `..` or a `/` of its own: a key that is not a plain path of
    /// names (an empty one, `.`, `..`, a backslash or a NUL) is no page here, so no address
    /// reads a file outside the content folder.
    pub fn read_page(&self, lang: &str, page_key: &str) -> Option<(String, &'static str)> {
        if page_key.contains(['\\', '\0'])
            || page_key
                .split('/')
                .any(|name| name.is_empty() || name == "." || name == "..")
        {
            return None;
        }
        let normalized_key = page_key.to_ascii_lowercase();
        let req_lang = SUPPORTED_DOCS_LANGUAGES
            .iter()
            .find(|l| l.code == lang)
            .map_or(DEFAULT_DOCS_LANGUAGE, |l| l.code);

        // 1. Requested language in-memory
        if let Some(md) = self
            .memory_pages
            .get(&(req_lang.to_string(), normalized_key.clone()))
        {
            return Some((md.clone(), req_lang));
        }
        // 2. Requested language on disk
        if let Some(ref root) = self.content_root {
            let p = root.join(req_lang).join(format!("{normalized_key}.md"));
            if let Ok(md) = std::fs::read_to_string(p) {
                return Some((md, req_lang));
            }
        }
        // 3. English fallback in-memory
        if req_lang != DEFAULT_DOCS_LANGUAGE {
            if let Some(md) = self
                .memory_pages
                .get(&(DEFAULT_DOCS_LANGUAGE.to_string(), normalized_key.clone()))
            {
                return Some((md.clone(), DEFAULT_DOCS_LANGUAGE));
            }
            if let Some(ref root) = self.content_root {
                let p = root
                    .join(DEFAULT_DOCS_LANGUAGE)
                    .join(format!("{normalized_key}.md"));
                if let Ok(md) = std::fs::read_to_string(p) {
                    return Some((md, DEFAULT_DOCS_LANGUAGE));
                }
            }
        }
        None
    }
}

/// Complete configuration & shared state for the `/docs` engine.
pub struct DocsEngine {
    /// Public origin (`https://oneuptime.com`).
    pub public_origin: String,
    /// Sidebar navigation tree.
    pub nav: Vec<DocsNavGroup>,
    /// Content store (filesystem and/or in-memory).
    pub content: DocsContentStore,
    /// Runtime placeholder substitution context.
    pub placeholders: DocsPlaceholderContext,
    /// Screenshot manifest for `screen:<shot>`.
    pub screens: DocsScreenManifest,
    /// Per-locale UI/nav dictionaries, shared with the views' `t`.
    pub locales: Arc<HashMap<String, DocsLocaleStrings>>,
    /// Optional glossary entries per language (`lang -> Vec<DocsGlossaryEntry>`).
    pub glossaries: HashMap<String, Vec<DocsGlossaryEntry>>,
    /// Feedback mode (`"send"`, `"keep"`, `"local"`).
    pub feedback_mode: String,
    /// Whether search-found-nothing reporting is active.
    pub is_search_reported: bool,
    /// Active help-links cache discriminant.
    pub help_links_key: String,
    /// Whether analytics sink is configured (when false, accepted reports are dropped silently).
    pub analytics_configured: bool,
    /// Whether the pages load Google Tag Manager (`GoogleTagManagerEnabled`: billing on, and
    /// `GOOGLE_TAG_MANAGER_ENABLED` not off).
    pub google_tag_manager: bool,
    /// Recorded valid feedback items (only populated when `analytics_configured == true`).
    pub recorded_feedback: RwLock<Vec<DocsFeedbackAnswer>>,
    /// Recorded valid scrubbed found-nothing reports (only populated when `analytics_configured == true`).
    pub recorded_found_nothing: RwLock<Vec<DocsSearchFoundNothing>>,
    /// Cached `llms.txt` and `llms-full.txt` (10m TTL).
    llms_cache: FutureCache<&'static str, String>,
    /// Rendered HTML page cache (`DocsPageCache`).
    page_cache: FutureCache<String, String>,
    /// Lazy per-language full-text search index cache.
    search_indexes: RwLock<HashMap<String, Arc<DocsLanguageSearchIndex>>>,
    /// The pages' views (`Views/`), ported to minijinja.
    views: DocsViews,
    /// The compiled Tailwind stylesheet the pages link, where the image has one.
    tailwind: Option<DocsTailwindStylesheet>,
}

impl fmt::Debug for DocsEngine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DocsEngine")
            .field("public_origin", &self.public_origin)
            .field("nav_groups", &self.nav.len())
            .field("feedback_mode", &self.feedback_mode)
            .finish()
    }
}

impl DocsEngine {
    /// Creates a new `DocsEngine` with compiled `minijinja` templates, 10m `llms.txt` cache,
    /// and rendered `DocsPageCache`.
    pub fn new(
        public_origin: impl Into<String>,
        nav: Vec<DocsNavGroup>,
        content: DocsContentStore,
        placeholders: DocsPlaceholderContext,
        screens: DocsScreenManifest,
        locales: HashMap<String, DocsLocaleStrings>,
    ) -> Self {
        let locales = Arc::new(locales);
        let statics = Arc::new(DocsStaticUrls::new(content.static_root.clone()));
        let views = DocsViews::new(Arc::clone(&locales), statics);
        Self {
            public_origin: public_origin.into().trim_end_matches('/').to_string(),
            nav,
            content,
            placeholders,
            screens,
            locales,
            glossaries: HashMap::new(),
            feedback_mode: "local".to_string(),
            is_search_reported: false,
            help_links_key: "default".to_string(),
            analytics_configured: false,
            google_tag_manager: false,
            recorded_feedback: RwLock::new(Vec::new()),
            recorded_found_nothing: RwLock::new(Vec::new()),
            llms_cache: FutureCache::builder()
                .max_capacity(4)
                .time_to_live(Duration::from_secs(600))
                .build(),
            page_cache: FutureCache::builder()
                .max_capacity(2000)
                .time_to_live(Duration::from_secs(600))
                .build(),
            search_indexes: RwLock::new(HashMap::new()),
            views,
            tailwind: None,
        }
    }

    /// Links the pages to the compiled Tailwind stylesheet the image's build wrote in
    /// `directory` (`mountTailwindStylesheet`), and serves it at `/docs/tailwind/`; where it
    /// wrote none, the pages build their styles in the browser as before.
    pub fn with_tailwind_directory(mut self, directory: &Path) -> Self {
        self.tailwind = DocsTailwindStylesheet::find(directory);
        self
    }

    /// The first page of `category` in the nav, as `"category/page"`, as Redirects.ts's
    /// getDocsCategoryFirstPage finds it: the first link whose URL, lower-cased, is
    /// exactly `/docs/<category>/<page>` (two names, no query or fragment), the category
    /// matched in any case.
    pub fn first_page_in_category(&self, category: &str) -> Option<String> {
        let target = category.to_lowercase();
        let is_name = |name: &str| !name.is_empty() && !name.contains(['/', '?', '#']);
        self.nav
            .iter()
            .flat_map(|g| g.links.iter())
            .find_map(|link| {
                let url = link.url.to_lowercase();
                let (cat, page) = url.strip_prefix("/docs/")?.split_once('/')?;
                (is_name(cat) && is_name(page) && cat == target).then(|| format!("{cat}/{page}"))
            })
    }

    /// The pages a reader may answer "Was this page helpful?" for, as DocsFeedback.ts's
    /// NAV_PAGES holds them: each `/docs/` link of the nav without its `/docs/`, as written.
    fn all_nav_page_keys(&self) -> HashSet<&str> {
        self.nav
            .iter()
            .flat_map(|g| g.links.iter())
            .filter_map(DocsNavLink::page_key)
            .collect()
    }

    /// Returns (or lazily builds) the full-text search index for `lang`.
    pub fn search_index_for(&self, lang: &str) -> Arc<DocsLanguageSearchIndex> {
        if let Some(existing) = self.search_indexes.read().get(lang) {
            return Arc::clone(existing);
        }
        let mut entries = Vec::new();
        for group in &self.nav {
            for link in &group.links {
                if let Some(key) = link.page_key() {
                    if let Some((md, _)) = self.content.read_page(lang, key) {
                        let rendered_md = self.placeholders.render_placeholders(&md);
                        entries.push((link, group.title.as_str(), rendered_md));
                    }
                }
            }
        }
        let built = Arc::new(DocsLanguageSearchIndex::build(&entries));
        self.search_indexes
            .write()
            .insert(lang.to_string(), Arc::clone(&built));
        built
    }

    /// Generates `/docs/llms.txt` (cached 10 minutes) as LlmsTxt.ts writes it: a heading,
    /// what OneUptime is, where the whole docs are in one file, then each section of the
    /// nav, in the order its groups first appear, with each of its groups and their links:
    /// a docs page by its Markdown and HTML addresses, a link off the site as it is.
    pub async fn get_llms_txt(&self) -> String {
        if let Some(cached) = self.llms_cache.get("llms.txt").await {
            return cached;
        }
        let origin = &self.public_origin;
        let mut lines: Vec<String> = vec![
            "# OneUptime Documentation".to_string(),
            String::new(),
            "> OneUptime is an open-source observability platform: uptime monitoring, status pages, incident management, on-call, logs, metrics, traces, and dashboards.".to_string(),
            String::new(),
            format!("Every documentation page is available as raw markdown (linked below — best for LLMs) and as an HTML page. The complete documentation concatenated into a single file is available at {origin}/docs/llms-full.txt"),
        ];
        let mut sections: Vec<&str> = Vec::new();
        for group in &self.nav {
            if !sections.contains(&group.section.as_str()) {
                sections.push(&group.section);
            }
        }
        for section in sections {
            lines.push(String::new());
            lines.push(format!("## {section}"));
            for group in self.nav.iter().filter(|g| g.section == section) {
                lines.push(String::new());
                lines.push(format!("### {}", group.title));
                lines.push(String::new());
                for link in &group.links {
                    lines.push(match link.page_key() {
                        Some(key) => format!(
                            "- [{}]({origin}/docs/as-markdown/{DEFAULT_DOCS_LANGUAGE}/{key}): raw markdown (HTML version: {origin}/docs/{DEFAULT_DOCS_LANGUAGE}/{key})",
                            link.title
                        ),
                        None => format!("- [{}]({})", link.title, link.url),
                    });
                }
            }
        }
        lines.push(String::new());
        let out = lines.join("\n");
        self.llms_cache.insert("llms.txt", out.clone()).await;
        out
    }

    /// Generates `/docs/llms-full.txt` (cached 10 minutes) as LlmsTxt.ts writes it: every
    /// English nav page with its placeholders filled in and its `screen:<shot>` addresses
    /// expanded, each under its nav title and the address of its HTML page.
    pub async fn get_llms_full_txt(&self) -> String {
        if let Some(cached) = self.llms_cache.get("llms-full.txt").await {
            return cached;
        }
        let origin = &self.public_origin;
        let mut parts: Vec<String> = vec![
            "# OneUptime Documentation".to_string(),
            String::new(),
            format!("> Complete OneUptime documentation as a single file. A per-page index is available at {origin}/docs/llms.txt"),
            String::new(),
        ];
        let pages = self
            .nav
            .iter()
            .flat_map(|g| g.links.iter())
            .filter_map(|link| {
                let key = link.page_key()?;
                let (md, _) = self.content.read_page(DEFAULT_DOCS_LANGUAGE, key)?;
                Some((link, key, md))
            });
        for (link, key, md) in pages {
            let markdown = expand_screen_addresses_in_markdown(
                &self.placeholders.render_placeholders(&md),
                DEFAULT_DOCS_LANGUAGE,
                &self.screens,
            );
            parts.push("---".to_string());
            parts.push(format!("# {}", link.title));
            parts.push(format!(
                "Source: {origin}/docs/{DEFAULT_DOCS_LANGUAGE}/{key}"
            ));
            parts.push(String::new());
            parts.push(markdown.trim().to_string());
            parts.push(String::new());
        }
        let out = parts.join("\n");
        self.llms_cache.insert("llms-full.txt", out.clone()).await;
        out
    }

    /// Generates `/docs/sitemap.xml`.
    pub fn generate_sitemap_xml(&self) -> String {
        let mut xml = String::from(
            r#"<?xml version="1.0" encoding="UTF-8"?><urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">"#,
        );
        for group in &self.nav {
            for link in &group.links {
                if let Some(key) = link.page_key() {
                    xml.push_str(&format!(
                        "<url><loc>{}/docs/en/{key}</loc></url>",
                        escape_html(&self.public_origin)
                    ));
                }
            }
        }
        xml.push_str("</urlset>");
        xml
    }

    /// Builds the `/docs/search-index/:lang.json` outline.
    pub fn search_outline_for(&self, lang: &str) -> Vec<DocsSearchOutlineEntry> {
        let idx = self.search_index_for(lang);
        idx.pages
            .iter()
            .map(|p| DocsSearchOutlineEntry {
                title: p.title.clone(),
                group: p.group.clone(),
                url: format!("/docs/{lang}/{}", p.page_key),
                summary: p.summary.clone(),
                headings: p.sections.iter().map(|s| s.heading.clone()).collect(),
            })
            .collect()
    }

    /// Builds the `/docs/glossary/:lang.json` payload with shared English anchor IDs.
    pub fn glossary_for(&self, lang: &str) -> DocsGlossary {
        let entries = self
            .glossaries
            .get(lang)
            .or_else(|| self.glossaries.get(DEFAULT_DOCS_LANGUAGE))
            .cloned()
            .unwrap_or_default();
        DocsGlossary {
            lang: lang.to_string(),
            entries,
        }
    }

    /// What every docs view is drawn with, for a page in `lang` at `current_path`.
    fn page_view(&self, lang: &str, current_path: String) -> DocsPageView {
        DocsPageView {
            lang: lang.to_string(),
            dir: docs_language_direction(lang),
            nav_runs: views::nav_runs(&self.nav, &self.locales, lang),
            supported_languages: SUPPORTED_DOCS_LANGUAGES,
            current_path,
            search_report: self.is_search_reported,
            enable_google_tag_manager: self.google_tag_manager,
            tailwind_stylesheet_href: self.tailwind.as_ref().map(DocsTailwindStylesheet::href),
            ..DocsPageView::default()
        }
    }

    /// The docs' 404 page in `lang` (Index.ts renderNotFound): the sidebar and the search
    /// box, so the reader can find the page they were after, at `current_path`.
    pub fn render_not_found_page(&self, lang: &str, current_path: &str) -> String {
        let page = self.page_view(lang, current_path.to_string());
        self.views
            .render("not_found.html", &page)
            .unwrap_or_default()
    }

    /// The languages the page `page_key` is written in (Translations.ts getLanguages):
    /// English, then each language whose own copy is a translation, not the English page
    /// left in its folder, in the docs' order; none without an English page.
    fn written_languages(&self, page_key: &str) -> Vec<&'static str> {
        let own_copy = |code: &str| {
            let (markdown, found) = self.content.read_page(code, page_key)?;
            (found == code).then_some(markdown)
        };
        let Some(english) = own_copy(DEFAULT_DOCS_LANGUAGE) else {
            return Vec::new();
        };
        let english = translations::EnglishPage::read(&english);
        SUPPORTED_DOCS_LANGUAGES
            .iter()
            .map(|language| language.code)
            .filter(|code| {
                *code == DEFAULT_DOCS_LANGUAGE
                    || own_copy(code).is_some_and(|copy| !english.is_copied_by(&copy))
            })
            .collect()
    }

    /// The page's canonical address and its translations' (Utils/Seo.ts getDocsPageSeo): a
    /// page served in English under another language's prefix names the English page, and
    /// a page written in one language alone names no translations.
    fn page_seo(&self, lang: &str, page_key: &str) -> (String, Vec<AlternateLink>) {
        let languages = self.written_languages(page_key);
        let url = |code: &str| format!("{}/docs/{code}/{page_key}", self.public_origin);
        let is_written = languages.contains(&lang);
        let canonical = url(if is_written {
            lang
        } else {
            DEFAULT_DOCS_LANGUAGE
        });
        if !is_written || languages.len() < 2 {
            return (canonical, Vec::new());
        }
        let mut alternates: Vec<AlternateLink> = languages
            .iter()
            .map(|code| AlternateLink {
                hreflang: code.to_string(),
                href: url(code),
            })
            .collect();
        alternates.push(AlternateLink {
            hreflang: "x-default".to_string(),
            href: url(DEFAULT_DOCS_LANGUAGE),
        });
        (canonical, alternates)
    }

    /// Renders a docs page with `DocsPageCache` as Index.ts's page handler draws `Index`:
    /// only a page DocsNav lists (a page with no `currentCategory` or `currentNavLink` is
    /// the docs' 404), with its category, its neighbours in the nav, "Was this page
    /// helpful?", and its canonical and translated addresses. An untranslated page shows
    /// the English copy, marked as English.
    pub async fn render_html_page(&self, lang: &str, page_key: &str) -> Option<String> {
        let cache_key = format!(
            "{lang}|{page_key}|{}|{}|{}|{}",
            self.help_links_key,
            self.feedback_mode,
            self.is_search_reported,
            self.google_tag_manager
        );
        if let Some(cached) = self.page_cache.get(&cache_key).await {
            return Some(cached);
        }

        let page_url = format!("/docs/{}", page_key.to_lowercase());
        let is_current = |link: &DocsNavLink| link.url.to_lowercase() == page_url;
        let category = self
            .nav
            .iter()
            .find(|group| group.links.iter().any(is_current))?;
        let current = category.links.iter().find(|link| is_current(link))?;
        let (raw_md, content_lang) = self.content.read_page(lang, page_key)?;

        let english_md = if content_lang != DEFAULT_DOCS_LANGUAGE {
            self.content
                .read_page(DEFAULT_DOCS_LANGUAGE, page_key)
                .map(|(m, _)| m)
        } else {
            None
        };
        let article_html = render_docs_markdown(
            &raw_md,
            lang,
            content_lang,
            &self.placeholders,
            &self.screens,
            self.locales.get(content_lang),
            english_md.as_deref(),
        );

        let t = |key: String| views::translate(&self.locales, lang, &key);
        let localized = |link: &DocsNavLink| PageLink {
            title: t(format!("navLinks.{}", link.title)),
            url: views::localize_docs_url(&link.url, lang),
        };
        // The pager walks the English nav, leaving out the links that leave the docs.
        let flat: Vec<(&DocsNavLink, &DocsNavGroup)> = self
            .nav
            .iter()
            .flat_map(|group| group.links.iter().map(move |link| (link, group)))
            .filter(|(link, _)| !link.url.starts_with("http") || link.url.contains("/docs/"))
            .collect();
        let at = flat.iter().position(|(link, _)| is_current(link));
        let pager = |index: Option<usize>| {
            let (link, group) = flat.get(index?)?;
            Some(PagerLink {
                link: localized(link),
                category: PagerCategory {
                    title: t(format!("navGroups.{}", group.title)),
                },
            })
        };
        let link = localized(current);
        let url = link.url.strip_suffix('/').unwrap_or(&link.url);
        let is_docs_hub = page_key == "introduction/getting-started"
            || url.ends_with("/introduction/getting-started");
        let (canonical_url, alternate_links) = self.page_seo(lang, page_key);
        let issue = views::docs_github_issue_url(page_key, &current.title, lang);

        let mut page = self.page_view(lang, format!("/docs/{lang}/{page_key}"));
        page.category = Some(PageCategory {
            title: t(format!("navGroups.{}", category.title)),
            url: category
                .links
                .first()
                .map(|first| views::localize_docs_url(&first.url, lang)),
        });
        page.link = Some(link);
        page.canonical_url = Some(canonical_url);
        page.alternate_links = alternate_links;
        page.content = Some(article_html);
        page.content_lang = Some(content_lang.to_string());
        page.content_dir = Some(docs_language_direction(content_lang));
        page.markdown_url = Some(format!("/docs/as-markdown/{lang}/{page_key}"));
        page.github_path = Some(page_key.to_string());
        page.is_docs_hub = is_docs_hub;
        page.feedback = Some(PageFeedback {
            page: page_key.to_string(),
            mode: self.feedback_mode.clone(),
            github_issue_url: Some(issue),
        });
        page.prev_link = pager(at.and_then(|index| index.checked_sub(1)));
        page.next_link = pager(at.map(|index| index + 1));
        let rendered = self.views.render("index.html", &page)?;

        self.page_cache.insert(cache_key, rendered.clone()).await;
        Some(rendered)
    }

    /// Mounts the complete `/docs` Axum router in exact load-bearing route order.
    pub fn into_router(self: Arc<Self>) -> Router {
        Router::new()
            .route("/docs", get(docs_root_redirect))
            .route("/docs/sitemap.xml", get(docs_sitemap))
            .route("/docs/llms.txt", get(docs_llms_txt))
            .route("/docs/llms-full.txt", get(docs_llms_full_txt))
            .route("/docs/search/{lang_file}", get(docs_search_json))
            .route(
                "/docs/search-index/{lang_file}",
                get(docs_search_index_json),
            )
            .route("/docs/glossary/{lang_file}", get(docs_glossary_json))
            // A GET for a report's address is a docs address like any other.
            .route(
                "/docs/feedback",
                post(docs_post_feedback).get(docs_wildcard_dispatch),
            )
            .route(
                "/docs/search/found-nothing",
                post(docs_post_found_nothing).get(docs_wildcard_dispatch),
            )
            .route("/docs/static/{*path}", get(docs_static_asset))
            .route("/docs/tailwind/{name}", get(docs_tailwind_stylesheet))
            .route("/docs/as-markdown/{*rest}", get(docs_as_markdown_dispatch))
            .route("/docs/{*rest}", get(docs_wildcard_dispatch))
            .with_state(self)
    }
}

/// What `encodeURIComponent` leaves as it is: letters, digits and `-_.!~*'()`.
const URI_COMPONENT: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// The names of a docs address after its prefix, as Express hands them to a route: read
/// from the path as it was sent (so a `%2F` is part of a name, not a new one) and each
/// decoded as `decodeURIComponent` decodes it. `None` when one does not decode (a `%`
/// without two hex digits after it, or bytes that are no UTF-8), which Express answers
/// 400. Empty names are left out.
fn decoded_names(raw: &str) -> Option<Vec<String>> {
    raw.split('/')
        .filter(|name| !name.is_empty())
        .map(|name| {
            let well_formed = name.split('%').skip(1).all(|after| {
                after.len() >= 2 && after.as_bytes()[..2].iter().all(u8::is_ascii_hexdigit)
            });
            well_formed
                .then(|| {
                    percent_encoding::percent_decode_str(name)
                        .decode_utf8()
                        .ok()
                })
                .flatten()
                .map(std::borrow::Cow::into_owned)
        })
        .collect()
}

fn with_query(target: &str, uri: &Uri) -> String {
    match uri.query() {
        Some(q) if !q.is_empty() => format!("{target}?{q}"),
        _ => target.to_string(),
    }
}

fn redirect_response(status: StatusCode, location: &str, extra_noindex: bool) -> Response {
    // The addresses are the request's own path and query or names of the nav: a Location
    // that is no header value is left out.
    let mut headers: HeaderMap = HeaderValue::from_str(location)
        .into_iter()
        .map(|value| (header::LOCATION, value))
        .collect();
    if extra_noindex {
        headers.insert(
            HeaderName::from_static("x-robots-tag"),
            HeaderValue::from_static("noindex"),
        );
    }
    (status, headers).into_response()
}

async fn docs_root_redirect(headers: HeaderMap) -> Response {
    let lang = pick_docs_language(None, accept_language_of(&headers).as_deref());
    let mut response = redirect_response(
        StatusCode::FOUND,
        &format!("/docs/{lang}/introduction/getting-started"),
        false,
    );
    response
        .headers_mut()
        .insert(header::VARY, HeaderValue::from_static("Accept-Language"));
    response
}

async fn docs_sitemap(State(engine): State<Arc<DocsEngine>>) -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/xml; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=600"),
        ],
        engine.generate_sitemap_xml(),
    )
        .into_response()
}

async fn docs_llms_txt(State(engine): State<Arc<DocsEngine>>) -> Response {
    let text = engine.get_llms_txt().await;
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=600"),
        ],
        text,
    )
        .into_response()
}

async fn docs_llms_full_txt(State(engine): State<Arc<DocsEngine>>) -> Response {
    let text = engine.get_llms_full_txt().await;
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=600"),
        ],
        text,
    )
        .into_response()
}

/// Whether JavaScript's `\s` (and so `String.prototype.trim`) takes `c` for white space.
fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

/// `Number(text)` as JavaScript reads a string: white space around the number, `""` is
/// `0`, `0x`/`0o`/`0b` integers and `Infinity` are numbers, anything else is `NaN`.
fn js_number(text: &str) -> f64 {
    let trimmed = text.trim_matches(is_js_space);
    if trimmed.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        let lower = trimmed.to_ascii_lowercase();
        if let Some(digits) = lower.strip_prefix(prefix) {
            if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
                return f64::NAN;
            }
            return digits.chars().fold(0.0, |value, c| {
                value * f64::from(radix) + f64::from(c.to_digit(radix).unwrap_or(0))
            });
        }
    }
    match trimmed {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    // Rust also reads "inf" and "nan", which JavaScript does not.
    if trimmed
        .bytes()
        .any(|b| b.is_ascii_alphabetic() && !b.eq_ignore_ascii_case(&b'e'))
    {
        return f64::NAN;
    }
    trimmed.parse::<f64>().unwrap_or(f64::NAN)
}

/// The `q` and `limit` of a search address as Node's handler reads them from Express's
/// `req.query`: `q` only when it is one string (a repeated key is an array, which is no
/// query), and `limit` as `Number(limit)`, kept only when finite and above 0, then cut
/// to DocsSearch.rank's `min(30, max(1, floor(limit)))`.
/// The value of `key` in a request's query when it is there once: Express's
/// `req.query[key]`, which is a string only then (twice, it is an array).
fn single_query_value(uri: &Uri, key: &str) -> Option<String> {
    let mut values = url::form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
        .filter(|(name, _)| name == key)
        .map(|(_, value)| value.into_owned());
    let first = values.next()?;
    values.next().is_none().then_some(first)
}

fn read_search_params(uri: &Uri) -> (String, Option<usize>) {
    let query = single_query_value(uri, "q").unwrap_or_default();
    // `Number(["1", "2"])` is `Number("1,2")`: NaN.
    let limit = single_query_value(uri, "limit").map_or(f64::NAN, |only| js_number(&only));
    let limit = (limit.is_finite() && limit > 0.0)
        .then(|| limit.floor().clamp(1.0, DOCS_SEARCH_MAX_LIMIT as f64) as usize);
    (query, limit)
}

async fn docs_search_json(
    State(engine): State<Arc<DocsEngine>>,
    AxumPath(lang_file): AxumPath<String>,
    uri: Uri,
) -> Response {
    // Index.ts routes only /docs/<route>/:lang.json here; any other name is a two-name
    // docs address (/docs/:categorypath/:pagepath).
    let Some(lang) = lang_file.strip_suffix(".json") else {
        return docs_wildcard_dispatch(State(engine), uri).await;
    };
    if !is_supported_docs_language(lang) {
        return json_response(
            StatusCode::NOT_FOUND,
            None,
            &serde_json::json!({ "query": "", "results": [], "words": [] }),
        );
    }
    let (query, limit) = read_search_params(&uri);
    let answer = if query.trim_matches(is_js_space).is_empty() {
        DocsSearchAnswer {
            query: String::new(),
            results: Vec::new(),
            words: Vec::new(),
        }
    } else {
        engine.search_index_for(lang).search(&query, lang, limit)
    };
    json_response(StatusCode::OK, Some("public, max-age=300"), &answer)
}

async fn docs_search_index_json(
    State(engine): State<Arc<DocsEngine>>,
    AxumPath(lang_file): AxumPath<String>,
    uri: Uri,
) -> Response {
    // Index.ts routes only /docs/<route>/:lang.json here; any other name is a two-name
    // docs address (/docs/:categorypath/:pagepath).
    let Some(lang) = lang_file.strip_suffix(".json") else {
        return docs_wildcard_dispatch(State(engine), uri).await;
    };
    if !is_supported_docs_language(lang) {
        return json_response(StatusCode::NOT_FOUND, None, &serde_json::json!([]));
    }
    json_response(
        StatusCode::OK,
        Some("public, max-age=600"),
        &engine.search_outline_for(lang),
    )
}

async fn docs_glossary_json(
    State(engine): State<Arc<DocsEngine>>,
    AxumPath(lang_file): AxumPath<String>,
    uri: Uri,
) -> Response {
    // Index.ts routes only /docs/<route>/:lang.json here; any other name is a two-name
    // docs address (/docs/:categorypath/:pagepath).
    let Some(lang) = lang_file.strip_suffix(".json") else {
        return docs_wildcard_dispatch(State(engine), uri).await;
    };
    if !is_supported_docs_language(lang) {
        return json_response(
            StatusCode::NOT_FOUND,
            None,
            &serde_json::json!({ "lang": lang, "entries": [] }),
        );
    }
    json_response(
        StatusCode::OK,
        Some("public, max-age=600"),
        &engine.glossary_for(lang),
    )
}

/// Node's `res.status(status).json(value)`, with its Cache-Control when it sets one. The
/// docs' answers are plain data, which always serialises.
fn json_response(
    status: StatusCode,
    cache_control: Option<&'static str>,
    value: &impl Serialize,
) -> Response {
    json_text_response(
        status,
        cache_control,
        serde_json::to_string(value).unwrap_or_default(),
    )
}

/// [`json_response`] for a body already written: one copy for every answer.
fn json_text_response(
    status: StatusCode,
    cache_control: Option<&'static str>,
    body: String,
) -> Response {
    let mut response = (
        status,
        [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
        body,
    )
        .into_response();
    if let Some(cache) = cache_control {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    }
    response
}

/// Node's `res.status(status).json({})`: how the report handlers refuse a body.
fn empty_json(status: StatusCode) -> Response {
    json_response(status, None, &serde_json::json!({}))
}

async fn docs_post_feedback(
    State(engine): State<Arc<DocsEngine>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let bytes = match read_bounded_report_body(&headers, &raw_body) {
        Ok(b) => b,
        Err(code) => {
            return empty_json(code);
        }
    };
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return empty_json(StatusCode::BAD_REQUEST);
    };
    let Some(obj) = val.as_object() else {
        return empty_json(StatusCode::BAD_REQUEST);
    };
    let Some(page) = obj.get("page").and_then(|v| v.as_str()) else {
        return empty_json(StatusCode::BAD_REQUEST);
    };
    let Some(is_helpful) = obj.get("isHelpful").and_then(|v| v.as_bool()) else {
        return empty_json(StatusCode::BAD_REQUEST);
    };
    if !engine.all_nav_page_keys().contains(page) {
        return empty_json(StatusCode::BAD_REQUEST);
    }
    let reason = match obj.get("reason") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(r)) => {
            if is_helpful || !DOCS_FEEDBACK_REASONS.contains(&r.as_str()) {
                return empty_json(StatusCode::BAD_REQUEST);
            }
            Some(r.clone())
        }
        Some(_) => return empty_json(StatusCode::BAD_REQUEST),
    };
    let language = obj
        .get("language")
        .and_then(|v| v.as_str())
        .filter(|l| is_supported_docs_language(l))
        .unwrap_or(DEFAULT_DOCS_LANGUAGE)
        .to_string();

    if engine.analytics_configured {
        engine.recorded_feedback.write().push(DocsFeedbackAnswer {
            page: page.to_string(),
            is_helpful,
            reason,
            language,
        });
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn docs_post_found_nothing(
    State(engine): State<Arc<DocsEngine>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let bytes = match read_bounded_report_body(&headers, &raw_body) {
        Ok(b) => b,
        Err(code) => {
            return empty_json(code);
        }
    };
    let Ok(val) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return empty_json(StatusCode::BAD_REQUEST);
    };
    let Some(query_str) = val.get("query").and_then(|v| v.as_str()) else {
        return empty_json(StatusCode::BAD_REQUEST);
    };
    // DocsSearchReport.read: `query.slice(0, 500).trim()`, at least 2 long, measured in
    // UTF-16 units as JavaScript measures text.
    let trimmed = js_prefix(query_str, 500)
        .trim_matches(is_js_space)
        .to_string();
    let query_length = trimmed.encode_utf16().count();
    if query_length < 2 {
        return empty_json(StatusCode::BAD_REQUEST);
    }
    let language = val
        .get("language")
        .and_then(|v| v.as_str())
        .filter(|l| is_supported_docs_language(l))
        .unwrap_or(DEFAULT_DOCS_LANGUAGE)
        .to_string();

    if engine.analytics_configured {
        let scrubbed_query = scrub_search_query_pii(&trimmed);
        engine
            .recorded_found_nothing
            .write()
            .push(DocsSearchFoundNothing {
                scrubbed_query,
                query_length,
                language,
            });
    }
    StatusCode::NO_CONTENT.into_response()
}

/// DocsStaticAssets.ts getDocsStaticCacheControl: a year, immutable, for a file of `css/`,
/// `fonts/`, `images/` or `js/` asked for by its current content (`?v=`, the first twelve
/// hex digits of its SHA-256); a day for a picture (`images/`) at its plain address; else
/// serve-static's own `public, max-age=0`.
fn docs_static_cache_control(file: &Path, folder: &str, version: Option<&str>) -> &'static str {
    use sha2::{Digest, Sha256};
    if !["css", "fonts", "images", "js"].contains(&folder) {
        return "public, max-age=0";
    }
    let is_current = version.is_some_and(|v| {
        v.len() == 12
            && std::fs::read(file)
                .is_ok_and(|bytes| hex::encode(Sha256::digest(&bytes)).starts_with(v))
    });
    match (is_current, folder) {
        (true, _) => "public, max-age=31536000, immutable",
        (false, "images") => "public, max-age=86400",
        (false, _) => "public, max-age=0",
    }
}

/// The docs' own files (`/docs/static`), as Index.ts serves them: each script, stylesheet
/// and drawing as the image compressed it to a browser that takes it, the rest as it is,
/// with DocsStaticAssets.ts's Cache-Control, the installers (`.ps1`, `.sh`) as text; a
/// dotfile, a path that steps out and a file that is not there are no file.
///
/// Not ported yet (a follow-up): serve-static's ETag, Last-Modified, conditional and range
/// requests, and its redirect of a folder's address to the same with a `/`.
async fn docs_static_asset(
    State(engine): State<Arc<DocsEngine>>,
    AxumPath(rel): AxumPath<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let Some(ref root) = engine.content.static_root else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let segments: Vec<&str> = rel.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    if rel.contains('\0') || segments.iter().any(|s| s.starts_with('.')) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let file = segments.iter().fold(root.clone(), |path, s| path.join(s));
    let folder = segments.first().copied().unwrap_or("");
    let version = single_query_value(&uri, "v");
    let cache_control = docs_static_cache_control(&file, folder, version.as_deref());
    let accept_encoding = headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok());
    let mut response = match serve_precompressed_file(root, &rel, accept_encoding, cache_control) {
        Some(compressible) => compressible,
        None => match std::fs::read(&file) {
            Ok(data) => (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, content_type_for_path(&file)),
                    (header::CACHE_CONTROL, cache_control),
                ],
                data,
            )
                .into_response(),
            Err(_) => return StatusCode::NOT_FOUND.into_response(),
        },
    };
    if rel.ends_with(".ps1") || rel.ends_with(".sh") {
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/plain; charset=utf-8"),
        );
    }
    response
}

async fn docs_as_markdown_dispatch(
    State(engine): State<Arc<DocsEngine>>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let raw_path = uri.path();
    // Index.ts's routes for moved pages send the new address alone, without the query.
    if let Some(target) = resolve_docs_permanent_redirect(raw_path) {
        return redirect_response(StatusCode::MOVED_PERMANENTLY, &target, true);
    }

    let Some(names) = decoded_names(raw_path.strip_prefix("/docs/as-markdown/").unwrap_or(""))
    else {
        return (
            StatusCode::BAD_REQUEST,
            [(HeaderName::from_static("x-robots-tag"), "noindex")],
        )
            .into_response();
    };
    let segments: Vec<&str> = names.iter().map(String::as_str).collect();
    let (lang, category, page) = match segments.as_slice() {
        // Index.ts: /docs/as-markdown/:lang/:category/:page answers in pickLanguage's
        // language, the reader's when :lang is none.
        [lang, cat, page] => (
            pick_docs_language(Some(lang), accept_language_of(&headers).as_deref()),
            *cat,
            *page,
        ),
        [cat, page] => (DEFAULT_DOCS_LANGUAGE, *cat, *page),
        _ => {
            return (
                StatusCode::NOT_FOUND,
                [(HeaderName::from_static("x-robots-tag"), "noindex")],
                "",
            )
                .into_response();
        }
    };

    let page_key = format!("{category}/{page}").to_lowercase();
    let Some((md, content_lang)) = engine.content.read_page(lang, &page_key) else {
        // Index.ts: res.status(404); res.send(""), which Express sends as HTML.
        return (
            StatusCode::NOT_FOUND,
            [
                (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                (HeaderName::from_static("x-robots-tag"), "noindex"),
            ],
            "",
        )
            .into_response();
    };
    let expanded = expand_screen_addresses_in_markdown(
        &engine.placeholders.render_placeholders(&md),
        content_lang,
        &engine.screens,
    );
    (
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/markdown; charset=utf-8"),
            ),
            (
                HeaderName::from_static("x-robots-tag"),
                HeaderValue::from_static("noindex"),
            ),
        ],
        expanded,
    )
        .into_response()
}

async fn docs_wildcard_dispatch(State(engine): State<Arc<DocsEngine>>, uri: Uri) -> Response {
    let raw_path = uri.path();

    // 1. All 9 permanent 301 redirects, matched on the path as it was sent, as Express
    // matches its routes (/docs/zh/* keeps the rest of it as it came: req.path), to the
    // new address alone, without the query, as Index.ts sends them.
    if let Some(target) = resolve_docs_permanent_redirect(raw_path) {
        return redirect_response(StatusCode::MOVED_PERMANENTLY, &target, false);
    }

    let Some(names) = decoded_names(raw_path.strip_prefix("/docs/").unwrap_or("")) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let segments: Vec<&str> = names.iter().map(String::as_str).collect();
    match segments.as_slice() {
        // GET /docs/:lang (or /docs/:category)
        [single] => {
            if is_supported_docs_language(single) {
                return redirect_response(
                    StatusCode::FOUND,
                    &format!("/docs/{single}/introduction/getting-started"),
                    false,
                );
            }
            if let Some(first_page) = engine.first_page_in_category(single) {
                let target = format!("/docs/{DEFAULT_DOCS_LANGUAGE}/{first_page}");
                return redirect_response(
                    StatusCode::MOVED_PERMANENTLY,
                    &with_query(&target, &uri),
                    false,
                );
            }
            docs_not_found(&engine, DEFAULT_DOCS_LANGUAGE, &uri)
        }
        // GET /docs/:lang/:category OR legacy GET /docs/:category/:page
        [first, second] => {
            if is_supported_docs_language(first) {
                if let Some(first_page) = engine.first_page_in_category(second) {
                    let target = format!("/docs/{first}/{first_page}");
                    return redirect_response(
                        StatusCode::MOVED_PERMANENTLY,
                        &with_query(&target, &uri),
                        false,
                    );
                }
                return docs_not_found(&engine, first, &uri);
            }
            let cat_lower = first.to_lowercase();
            let page_lower = second.to_lowercase();
            if NOT_PAGE_CATEGORIES.contains(&cat_lower.as_str())
                || matches!(cat_lower.as_str(), "." | "..")
                || matches!(page_lower.as_str(), "." | "..")
            {
                return docs_not_found(&engine, DEFAULT_DOCS_LANGUAGE, &uri);
            }
            // Redirects.ts getLegacyDocsPageTarget: each name encodeURIComponent'd.
            let target = format!(
                "/docs/{DEFAULT_DOCS_LANGUAGE}/{}/{}",
                percent_encoding::utf8_percent_encode(&cat_lower, URI_COMPONENT),
                percent_encoding::utf8_percent_encode(&page_lower, URI_COMPONENT)
            );
            redirect_response(
                StatusCode::MOVED_PERMANENTLY,
                &with_query(&target, &uri),
                false,
            )
        }
        // GET /docs/:lang/:category/:page
        [lang, category, page] if is_supported_docs_language(lang) => {
            let page_key = format!("{category}/{page}").to_lowercase();
            match engine.render_html_page(lang, &page_key).await {
                Some(html) => (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                    html,
                )
                    .into_response(),
                None => docs_not_found(&engine, lang, &uri),
            }
        }
        _ => docs_not_found(&engine, DEFAULT_DOCS_LANGUAGE, &uri),
    }
}

/// The docs' 404 page in `lang`, for the request at `uri` (its `req.originalUrl`).
fn docs_not_found(engine: &DocsEngine, lang: &str, uri: &Uri) -> Response {
    let current_path = uri
        .path_and_query()
        .map_or(uri.path(), |path| path.as_str());
    (
        StatusCode::NOT_FOUND,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        engine.render_not_found_page(lang, current_path),
    )
        .into_response()
}

/// The docs' compiled Tailwind stylesheet (TailwindStylesheet.ts serveTailwindStylesheet):
/// the current build's address for a year, another build's (a page a browser kept from
/// before a deploy) with the current file and no caching. Any other address under the
/// prefix is the docs' to answer.
async fn docs_tailwind_stylesheet(
    State(engine): State<Arc<DocsEngine>>,
    AxumPath(name): AxumPath<String>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let sheet = engine
        .tailwind
        .as_ref()
        .filter(|_| views::is_tailwind_stylesheet_name(&name));
    let Some(sheet) = sheet else {
        return docs_wildcard_dispatch(State(engine.clone()), uri).await;
    };
    let cache_control = if uri.path() == sheet.href() {
        "public, max-age=31536000, immutable"
    } else {
        "no-store"
    };
    let accept_encoding = headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok());
    serve_precompressed_file(
        &sheet.directory,
        &sheet.name,
        accept_encoding,
        cache_control,
    )
    .unwrap_or(StatusCode::NOT_FOUND.into_response())
}
