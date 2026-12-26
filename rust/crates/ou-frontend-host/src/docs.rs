//! Full `/docs` documentation engine supporting all 17 locales (including RTL `fa`),
//! load-bearing route order, all 9 permanent `301` redirects, `pulldown-cmark`
//! rendering with allow-listed `{{PLACEHOLDER}}` substitution, localized callouts,
//! `screen:<shot>` resolution, French NBSP rules, English anchor aliases on translated
//! headings, a search that forgives typos ([`search`]), `/docs/llms.txt` & `/docs/llms-full.txt`,
//! `X-Robots-Tag: noindex` raw markdown endpoints, and 2 KiB-capped feedback/search reports
//! (`#13767`).

use crate::ingress::{serve_precompressed_file, serve_static_file_with_headers};
use crate::site_links::{read_links, DocsSiteLinks, DocsSiteLinksReader};
use axum::http::{header, HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::Router;
use flate2::read::GzDecoder;
use moka::future::Cache as FutureCache;
use ou_cache::record_moka_eviction;
use ou_runtime::app_metrics::cache::{count_cache_lookups, CacheOutcome, CacheTier};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

pub mod ai_index;
pub mod ai_markdown;
pub mod ai_reader;
pub mod analytics;
pub mod extensions;
pub mod feedback_store;
pub mod search;
pub mod search_words;
pub mod translations;
pub mod views;

pub use analytics::{
    DocsAnalyticsEvent, DocsAnalyticsSink, DocsEdition, PostHogDocsAnalyticsSink,
    DOCS_FEEDBACK_GIVEN_EVENT, DOCS_SEARCH_FOUND_NOTHING_EVENT,
};

use ai_markdown::summarize_docs_page;
use ai_reader::{DocsAiReader, DocsAiSource};
use feedback_store::PgDocsFeedbackStore;
use views::{
    AlternateLink, DocsPageView, DocsStaticUrls, DocsTailwindStylesheet, DocsViews, PageCategory,
    PageFeedback, PageLink, PagerCategory, PagerLink,
};

mod handlers;
mod markdown;

use handlers::{
    docs_as_markdown_dispatch, docs_glossary_json, docs_llms_full_txt, docs_llms_txt,
    docs_post_feedback, docs_post_found_nothing, docs_root_redirect, docs_search_index_json,
    docs_search_json, docs_sitemap, docs_static_asset, docs_tailwind_stylesheet,
    docs_wildcard_dispatch, is_js_space, js_number, URI_COMPONENT,
};
pub use markdown::{
    add_english_anchor_aliases, apply_french_nbsp_in_html, expand_screen_addresses_in_markdown,
    get_english_anchor_aliases, localize_docs_href, read_markdown_headings, render_docs_markdown,
    resolve_docs_permanent_redirect, slugify_heading, slugify_markdown_heading,
    strip_leading_h1_line, DocsAnchorAlias, ExtractedHeading,
};
use markdown::{escape_html, fence_of};
pub use search::{
    DocsGlossary, DocsGlossaryEntry, DocsGlossaryLink, DocsSearchAnswer, DocsSearchOutlineEntry,
    DocsSearchResult,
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
    /// Loads `images/screens/manifest.json` from a Docs `Static/` directory (`DocsScreenFiles.ts`).
    pub fn load_from_static_root(static_root: &Path) -> Self {
        extensions::load_screen_manifest_from_static_root(static_root)
    }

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

impl DocsPlaceholderContext {
    /// Builds a real runtime placeholder context from environment variables (`APP_VERSION`,
    /// `IP_WHITELIST`), `ou-schema-ir`, and the Azure metrics catalog.
    pub fn from_runtime() -> Self {
        extensions::build_runtime_placeholder_context()
    }
}

impl Default for DocsPlaceholderContext {
    fn default() -> Self {
        Self::from_runtime()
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
    /// `{{timestamp}}`) as it is, using the context's default (English) table chrome.
    pub fn render_placeholders(&self, markdown: &str) -> String {
        self.render_placeholders_for_locale(markdown, None)
    }

    /// Fills in all allow-listed `Placeholders.ts` tokens for a page's locale, translating
    /// permission table headers/scope/yes-no cells and CLI resource table headers when
    /// `locale` provides localized UI strings (Azure stream kept metrics stay language-neutral
    /// per `CloudStreamKeptMetrics.ts`).
    pub fn render_placeholders_for_locale(
        &self,
        markdown: &str,
        locale: Option<&DocsLocaleStrings>,
    ) -> String {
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

        let needs_localized_perms = locale.is_some_and(|loc| {
            [
                "permissionsColRole",
                "permissionsColPermission",
                "permissionsColKey",
                "permissionsColScope",
                "permissionsColLabels",
                "permissionsColDescription",
                "permissionsScopeSelectable",
                "permissionsScopeProjectWide",
                "permissionsYes",
                "permissionsNo",
            ]
            .iter()
            .any(|k| loc.ui.get(*k).is_some_and(|v| !v.is_empty()))
        }) && (markdown.contains("{{PERMISSION_ROLE_TABLES}}")
            || markdown.contains("{{PERMISSION_GRANULAR_TABLES}}")
            || markdown.contains("{{PERMISSION_SCOPE_EXEMPT_ROLES}}"));

        let localized_perms =
            needs_localized_perms.then(|| extensions::build_permission_tables_for_locale(locale));

        let needs_localized_cli = locale.is_some_and(|loc| {
            [
                "cliResourcesColCommand",
                "cliResourcesColResource",
                "cliResourcesColSubcommands",
            ]
            .iter()
            .any(|k| loc.ui.get(*k).is_some_and(|v| !v.is_empty()))
        }) && markdown.contains("{{CLI_RESOURCE_COMMANDS}}");

        let localized_cli =
            needs_localized_cli.then(|| extensions::build_cli_resource_commands_for_locale(locale));

        let role_tables = localized_perms
            .as_ref()
            .map_or(self.role_permissions_table.as_str(), |p| {
                p.role_tables.as_str()
            });
        let granular_tables = localized_perms
            .as_ref()
            .map_or(self.granular_permissions_table.as_str(), |p| {
                p.granular_tables.as_str()
            });
        let scope_exempt = localized_perms
            .as_ref()
            .map_or(self.scope_exempt_roles_table.as_str(), |p| {
                p.scope_exempt_roles.as_str()
            });
        let cli_commands = localized_cli
            .as_deref()
            .unwrap_or(self.cli_resource_commands.as_str());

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
            ("{{PERMISSION_ROLE_TABLES}}", role_tables),
            ("{{PERMISSION_GRANULAR_TABLES}}", granular_tables),
            ("{{PERMISSION_SCOPE_EXEMPT_ROLES}}", scope_exempt),
            ("{{PERMISSION_ROLE_COUNT}}", &self.role_permission_count),
            (
                "{{PERMISSION_TOTAL_COUNT}}",
                &self.granular_permission_count,
            ),
            ("{{CLI_RESOURCE_COMMANDS}}", cli_commands),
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
// Feedback & Found-Nothing Reporting (2 KiB cap, gzip inflation, PII scrubbing)
// ============================================================================

/// Whether a single search word could name or reach a person or record
/// (`isSearchWordThatIdentifies` in `Common/Types/Analytics/ProductEvent.ts`).
fn is_search_word_that_identifies(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    if word.contains('@') || word.contains("://") || lower.starts_with("www.") {
        return true;
    }
    let chars: Vec<char> = word.chars().collect();
    let has_dot_between_letters = chars
        .windows(3)
        .any(|w| w[0].is_alphabetic() && w[1] == '.' && w[2].is_alphabetic());
    if has_dot_between_letters {
        return true;
    }
    let has_two_digits = chars
        .windows(2)
        .any(|w| w[0].is_ascii_digit() && w[1].is_ascii_digit());
    if has_two_digits {
        return true;
    }
    let has_digit = chars.iter().any(char::is_ascii_digit);
    has_digit && ou_config::js::utf16_len(word) > 6
}

/// Scrubs emails, URLs, hostnames, and numbers from a failed search query and truncates to
/// 40 UTF-16 code units at a word boundary (`toSearchQueryWords` in `ProductEvent.ts`).
pub fn scrub_search_query_pii(raw: &str) -> String {
    let words = raw
        .split(ou_config::js::is_whitespace)
        .filter(|word| !word.is_empty() && !is_search_word_that_identifies(word))
        .collect::<Vec<_>>()
        .join(" ");
    if ou_config::js::utf16_len(&words) <= 40 {
        return words;
    }
    let cut = ou_config::js::utf16_prefix(&words, 40);
    let trimmed = match cut.rfind(' ') {
        Some(last_space) if last_space > 0 => &cut[..last_space],
        _ => cut,
    };
    ou_config::js::trim(trimmed).to_string()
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
    /// Feedback mode (`"send"`, `"keep"`, `"local"`): `"send"` where product analytics is set
    /// up, else `"local"`, which a page shows as `"keep"` while the server keeps the answers
    /// ([`Self::with_feedback_store`]).
    pub feedback_mode: String,
    /// Whether search-found-nothing reporting is active.
    pub is_search_reported: bool,
    /// Where a page's links come from: the server's Help and Support settings (`helpLinks`,
    /// `DocsSiteLinksStore`), none on a server that serves the docs alone, whose pages link to
    /// what they always did ([`Self::with_site_links`]).
    site_links: Option<Arc<dyn DocsSiteLinksReader>>,
    /// Whether analytics sink is configured (when false, accepted reports are dropped silently).
    pub analytics_configured: bool,
    /// Product edition attached to docs analytics events (`cloud`, `enterprise`, `community`).
    pub edition: DocsEdition,
    /// Injectable analytics sink (defaults to bounded fire-and-forget PostHog HTTP capture when
    /// `ANALYTICS_KEY` and `ANALYTICS_HOST` are configured).
    analytics_sink: Option<Arc<dyn DocsAnalyticsSink>>,
    /// Whether the pages load Google Tag Manager (`GoogleTagManagerEnabled`: billing on, and
    /// `GOOGLE_TAG_MANAGER_ENABLED` not off).
    pub google_tag_manager: bool,
    /// Where "Was this page helpful?" answers are kept for this server's admins, while a master
    /// admin keeps them (`DocsFeedbackStore`): the app's, none on a server that serves the docs
    /// alone.
    feedback_store: Option<Arc<PgDocsFeedbackStore>>,
    /// Cached `llms.txt` and `llms-full.txt` (10m TTL).
    llms_cache: FutureCache<&'static str, String>,
    /// Rendered HTML page cache (`DocsPageCache`).
    page_cache: FutureCache<String, String>,
    /// The docs' outline in each language asked for (10m TTL, as Node's `SearchIndex.ts` kept it).
    outlines: FutureCache<String, Arc<Vec<DocsSearchOutlineEntry>>>,
    /// Whose indexes the search box reads: the server's reader of the docs
    /// ([`Self::with_reader`]), or one of these docs' own.
    reader: OnceLock<Arc<DocsAiReader>>,
    /// Cached SHA-256 asset version lookup shared with the page views and static file handler.
    static_urls: Arc<DocsStaticUrls>,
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
        mut screens: DocsScreenManifest,
        locales: HashMap<String, DocsLocaleStrings>,
    ) -> Self {
        if screens.shots.is_empty() {
            if let Some(ref static_root) = content.static_root {
                screens = DocsScreenManifest::load_from_static_root(static_root);
            }
        }
        let glossaries = content
            .content_root
            .as_deref()
            .map(extensions::load_glossaries_from_content_root)
            .unwrap_or_default();

        let process_env = ou_config::EnvSource::from_os_pairs(std::env::vars_os());
        let edition = DocsEdition::from_env(&process_env);
        let analytics_sink: Option<Arc<dyn DocsAnalyticsSink>> =
            PostHogDocsAnalyticsSink::from_env(&process_env)
                .map(|sink| Arc::new(sink) as Arc<dyn DocsAnalyticsSink>);
        let has_analytics = analytics_sink.is_some();
        let feedback_mode = if has_analytics {
            "send".to_string()
        } else {
            "local".to_string()
        };
        let is_search_reported = has_analytics;

        let locales = Arc::new(locales);
        let statics = Arc::new(DocsStaticUrls::new(content.static_root.clone()));
        let views = DocsViews::new(Arc::clone(&locales), Arc::clone(&statics));
        Self {
            public_origin: public_origin.into().trim_end_matches('/').to_string(),
            nav,
            content,
            placeholders,
            screens,
            locales,
            glossaries,
            feedback_mode,
            is_search_reported,
            site_links: None,
            analytics_configured: has_analytics,
            edition,
            analytics_sink,
            google_tag_manager: false,
            feedback_store: None,
            llms_cache: FutureCache::builder()
                .max_capacity(4)
                .time_to_live(Duration::from_secs(600))
                .eviction_listener(|_k, _v, cause| {
                    record_moka_eviction(CacheTier::MemoryTtl, cause);
                })
                .build(),
            page_cache: FutureCache::builder()
                .max_capacity(2000)
                .time_to_live(Duration::from_secs(600))
                .eviction_listener(|_k, _v, cause| {
                    record_moka_eviction(CacheTier::MemoryTtl, cause);
                })
                .build(),
            outlines: FutureCache::builder()
                .max_capacity(SUPPORTED_DOCS_LANGUAGES.len() as u64)
                .time_to_live(Duration::from_secs(600))
                .eviction_listener(|_k, _v, cause| {
                    record_moka_eviction(CacheTier::MemoryTtl, cause);
                })
                .build(),
            reader: OnceLock::new(),
            static_urls: statics,
            views,
            tailwind: None,
        }
    }

    /// Configures an explicit [`DocsAnalyticsSink`] (marking product analytics configured,
    /// switching feedback mode to `"send"`, and enabling search-found-nothing reporting).
    pub fn with_analytics_sink(mut self, sink: Arc<dyn DocsAnalyticsSink>) -> Self {
        self.analytics_sink = Some(sink);
        self.analytics_configured = true;
        self.feedback_mode = "send".to_string();
        self.is_search_reported = true;
        self
    }

    /// Sets the [`DocsEdition`] reported on docs product analytics events.
    pub fn with_edition(mut self, edition: DocsEdition) -> Self {
        self.edition = edition;
        self
    }

    /// Links the pages to the compiled Tailwind stylesheet the image's build wrote in
    /// `directory` (`mountTailwindStylesheet`), and serves it at `/docs/tailwind/`; where it
    /// wrote none, the pages build their styles in the browser as before.
    pub fn with_tailwind_directory(mut self, directory: &Path) -> Self {
        self.tailwind = DocsTailwindStylesheet::find(directory);
        self
    }

    /// Answers the search box from `reader`'s indexes, the ones the MCP server and OneUptime AI
    /// search: a language's index is in memory once, whoever searches the docs.
    pub fn with_reader(mut self, reader: Arc<DocsAiReader>) -> Self {
        self.reader = OnceLock::from(reader);
        self
    }

    /// Keeps "Was this page helpful?" answers in `store` while a master admin keeps them
    /// (`DocsFeedbackStore.useKeeper`): the pages then say so, and post them.
    pub fn with_feedback_store(mut self, store: PgDocsFeedbackStore) -> Self {
        self.feedback_store = Some(Arc::new(store));
        self
    }

    /// The same engine, drawing each page's links as `reader` reads them for its request.
    pub fn with_site_links(mut self, reader: Arc<dyn DocsSiteLinksReader>) -> Self {
        self.site_links = Some(reader);
        self
    }

    /// What a page asked for with `headers` links to (`DocsSiteLinksStore.getLinks`): none
    /// without the server's settings, and the page links to what it always did.
    pub async fn site_links(&self, headers: &HeaderMap) -> Option<DocsSiteLinks> {
        read_links(self.site_links.as_ref(), headers).await
    }

    /// What a page's "Was this page helpful?" does with an answer (`DocsFeedback.getMode`):
    /// send it where product analytics is set up, keep it while the server keeps answers, or
    /// nothing.
    async fn page_feedback_mode(&self) -> String {
        if self.feedback_mode == "local" {
            if let Some(store) = &self.feedback_store {
                if store.is_kept().await {
                    return "keep".to_string();
                }
            }
        }
        self.feedback_mode.clone()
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

    /// Whose indexes the search box reads.
    fn reader(&self) -> &Arc<DocsAiReader> {
        self.reader.get_or_init(|| {
            Arc::new(DocsAiReader::new(DocsAiSource::new(
                &self.nav,
                self.content.clone(),
                (*self.locales).clone(),
            )))
        })
    }

    /// The results for `query` in the docs of `lang`, best first: `limit` of them at most, 20
    /// where it is not said ([`search::rank`]). The first search in a language waits for its index.
    pub async fn search(
        self: &Arc<Self>,
        query: &str,
        lang: &str,
        limit: Option<usize>,
    ) -> Result<DocsSearchAnswer, String> {
        let index = self.reader().index(lang).await?;
        let engine = Arc::clone(self);
        let query = query.to_string();
        tokio::task::spawn_blocking(move || {
            search::rank(&index, &query, limit, &engine.placeholders)
        })
        .await
        .map_err(|error| format!("Searching the docs stopped: {error}"))
    }

    /// Generates `/docs/llms.txt` (cached 10 minutes) as LlmsTxt.ts writes it: a heading,
    /// what OneUptime is, where the whole docs are in one file, then each section of the
    /// nav, in the order its groups first appear, with each of its groups and their links:
    /// a docs page by its Markdown and HTML addresses, a link off the site as it is.
    pub async fn get_llms_txt(&self) -> String {
        if let Some(cached) = self.llms_cache.get("llms.txt").await {
            count_cache_lookups(CacheTier::MemoryTtl, CacheOutcome::Hit, 1);
            return cached;
        }
        count_cache_lookups(CacheTier::MemoryTtl, CacheOutcome::Miss, 1);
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
            count_cache_lookups(CacheTier::MemoryTtl, CacheOutcome::Hit, 1);
            return cached;
        }
        count_cache_lookups(CacheTier::MemoryTtl, CacheOutcome::Miss, 1);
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

    /// Generates `/docs/sitemap.xml` with every page that exists on disk in English and each
    /// language it is genuinely translated into (deduplicating nav keys and skipping missing pages
    /// and English fallback copies whose canonical is `/docs/en/...`).
    pub fn generate_sitemap_xml(&self) -> String {
        let mut xml = String::from(
            r#"<?xml version="1.0" encoding="UTF-8"?><urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">"#,
        );
        let origin = escape_html(&self.public_origin);
        let mut seen = HashSet::new();
        for group in &self.nav {
            for link in &group.links {
                let Some(key) = link.page_key() else {
                    continue;
                };
                if !seen.insert(key) {
                    continue;
                }
                for lang in self.written_languages(key) {
                    xml.push_str(&format!("<url><loc>{origin}/docs/{lang}/{key}</loc></url>"));
                }
            }
        }
        xml.push_str("</urlset>");
        xml
    }

    /// Returns the cached `/docs/sitemap.xml` (10-minute TTL, matching Node's `DocsSitemap`).
    pub async fn get_sitemap_xml(&self) -> String {
        if let Some(cached) = self.llms_cache.get("sitemap.xml").await {
            count_cache_lookups(CacheTier::MemoryTtl, CacheOutcome::Hit, 1);
            return cached;
        }
        count_cache_lookups(CacheTier::MemoryTtl, CacheOutcome::Miss, 1);
        let xml = self.generate_sitemap_xml();
        self.llms_cache.insert("sitemap.xml", xml.clone()).await;
        xml
    }

    /// The docs' outline in `lang`, `/docs/search-index/<lang>.json`: each page's title, group,
    /// address, first paragraph and headings (cached 10 minutes).
    pub async fn search_outline_for(
        self: &Arc<Self>,
        lang: &str,
    ) -> Result<Arc<Vec<DocsSearchOutlineEntry>>, String> {
        if let Some(cached) = self.outlines.get(lang).await {
            count_cache_lookups(CacheTier::MemoryTtl, CacheOutcome::Hit, 1);
            return Ok(cached);
        }
        count_cache_lookups(CacheTier::MemoryTtl, CacheOutcome::Miss, 1);
        let engine = Arc::clone(self);
        let language = lang.to_string();
        let made = async move {
            tokio::task::spawn_blocking(move || {
                let (nav, content, locales) = (&engine.nav, &engine.content, &engine.locales);
                Arc::new(search::outline(nav, content, locales, &language))
            })
            .await
            .map_err(|error| format!("Making the docs' outline stopped: {error}"))
        };
        self.outlines
            .try_get_with(lang.to_string(), made)
            .await
            .map_err(|error| error.to_string())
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
    pub fn render_not_found_page(
        &self,
        lang: &str,
        current_path: &str,
        links: Option<&DocsSiteLinks>,
    ) -> String {
        let mut page = self.page_view(lang, current_path.to_string());
        page.help_links = links.cloned();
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
    ///
    /// Its links (`links`) follow the server's Help and Support settings: OneUptime's GitHub,
    /// "Edit on GitHub" and a no's "Tell us on GitHub" go with them, and a page whose answer
    /// would go nowhere - nothing kept or sent, and no GitHub to tell - does not ask "Was this
    /// page helpful?" at all (`DocsFeedback.getPageFeedback`).
    pub async fn render_html_page(
        &self,
        lang: &str,
        page_key: &str,
        links: Option<&DocsSiteLinks>,
    ) -> Option<String> {
        let feedback_mode = self.page_feedback_mode().await;
        let cache_key = format!(
            "{lang}|{page_key}|{}|{}|{}|{}",
            DocsSiteLinks::cache_key(links),
            feedback_mode,
            self.is_search_reported,
            self.google_tag_manager
        );
        if let Some(cached) = self.page_cache.get(&cache_key).await {
            count_cache_lookups(CacheTier::MemoryTtl, CacheOutcome::Hit, 1);
            return Some(cached);
        }
        count_cache_lookups(CacheTier::MemoryTtl, CacheOutcome::Miss, 1);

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
        let is_github_shown = links.is_none_or(|links| links.is_github_shown);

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
        let summary = summarize_docs_page(&self.placeholders.render_placeholders(&raw_md));
        page.page_description = Some(summary.description).filter(|words| !words.is_empty());
        page.content = Some(views::with_card_icons(&article_html, lang, &self.nav));
        page.content_lang = Some(content_lang.to_string());
        page.content_dir = Some(docs_language_direction(content_lang));
        page.markdown_url = Some(format!("/docs/as-markdown/{lang}/{page_key}"));
        page.github_path = Some(page_key.to_string());
        page.is_docs_hub = is_docs_hub;
        page.feedback = (feedback_mode != "local" || is_github_shown).then(|| PageFeedback {
            page: page_key.to_string(),
            github_issue_url: is_github_shown
                .then(|| views::docs_github_issue_url(page_key, &current.title, lang)),
            mode: feedback_mode,
        });
        page.help_links = links.cloned();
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

#[cfg(test)]
mod cache_eviction_tests {
    use super::*;

    #[tokio::test]
    async fn docs_engine_cache_eviction_listeners_and_not_found_nav_paths_work() {
        let engine = DocsEngine::new(
            "https://oneuptime.com",
            vec![DocsNavGroup {
                section: "Core".to_string(),
                title: "Intro".to_string(),
                links: vec![DocsNavLink {
                    title: "BadUrl".to_string(),
                    url: "/not-docs".to_string(),
                    is_guide: false,
                }],
            }],
            DocsContentStore::default(),
            DocsPlaceholderContext::default(),
            DocsScreenManifest::default(),
            HashMap::new(),
        );
        assert!(engine.first_page_in_category("intro").is_none());
        engine.llms_cache.insert("llms", "body".to_string()).await;
        engine.llms_cache.invalidate(&"llms").await;
        engine.llms_cache.run_pending_tasks().await;
        engine
            .page_cache
            .insert("k".to_string(), "html".to_string())
            .await;
        engine.page_cache.invalidate("k").await;
        engine.page_cache.run_pending_tasks().await;
    }
}
