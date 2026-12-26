//! The docs' pages as Node draws them: `FeatureSet/Docs/Views/Index.ejs` and
//! `NotFound.ejs` with their partials, ported to minijinja in `views/`, each
//! partial under the name the others include it by.
//!
//! EJS compiles the docs' views with `rmWhitespace` (Index.ts
//! `DOCS_VIEW_OPTIONS`, #12600), and so are these: every line without its
//! leading and trailing whitespace, and no blank line. A value is written as
//! EJS writes it, and the views call what Node hands them: `t` (Utils/I18n.ts
//! makeT) and `docs_static` (Utils/DocsStaticAssets.ts docsStaticUrl).

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::SystemTime;

use minijinja::value::Value;
use minijinja::{AutoEscape, Environment, Error, Output, State};
use parking_lot::Mutex;
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::{
    apply_french_nbsp_in_html, is_supported_docs_language, DocsLanguage, DocsLocaleStrings,
    DocsNavGroup, DEFAULT_DOCS_LANGUAGE, URI_COMPONENT,
};

/// The views, by the names they include each other with.
const VIEWS: &[(&str, &str)] = &[
    ("index.html", include_str!("views/index.html")),
    ("not_found.html", include_str!("views/not_found.html")),
    ("head.html", include_str!("views/head.html")),
    ("header.html", include_str!("views/header.html")),
    ("mobile_nav.html", include_str!("views/mobile_nav.html")),
    ("nav.html", include_str!("views/nav.html")),
    ("content.html", include_str!("views/content.html")),
    (
        "docs_hub_hero.html",
        include_str!("views/docs_hub_hero.html"),
    ),
    (
        "page_feedback.html",
        include_str!("views/page_feedback.html"),
    ),
    ("pagination.html", include_str!("views/pagination.html")),
    (
        "open_source_commitment.html",
        include_str!("views/open_source_commitment.html"),
    ),
    ("footer.html", include_str!("views/footer.html")),
    ("search_modal.html", include_str!("views/search_modal.html")),
    ("scripts.html", include_str!("views/scripts.html")),
    (
        "inter_font_preload.html",
        include_str!("views/inter_font_preload.html"),
    ),
    (
        "inter_font_faces.html",
        include_str!("views/inter_font_faces.html"),
    ),
    (
        "arabic_script_font_face.html",
        include_str!("views/arabic_script_font_face.html"),
    ),
    // Common/Server/Views/Partials/AnalyticsConsent.ejs, which the marketing
    // site includes too: converted once, for ou-home, and included from there.
    (
        "analytics_consent.html",
        include_str!("../../../ou-home/templates/_common/AnalyticsConsent.html.j2"),
    ),
];

/// The folders whose files are named by their content (`VERSIONED_FOLDERS`).
const VERSIONED_FOLDERS: &[&str] = &["css", "fonts", "images", "js"];

/// The sections a translation key may name (`TRANSLATABLE_SECTIONS`).
const TRANSLATABLE_SECTIONS: &[&str] = &["ui", "navSections", "navGroups", "navLinks"];

/// A view as EJS's `rmWhitespace` compiles it: each line trimmed, and the
/// lines that are left empty left out.
pub fn without_indentation(view: &str) -> String {
    let lines: Vec<&str> = view
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    lines.join("\n")
}

/// Every view, prepared once for every engine.
fn prepared_views() -> &'static [(&'static str, String)] {
    static PREPARED: OnceLock<Vec<(&'static str, String)>> = OnceLock::new();
    PREPARED.get_or_init(|| {
        VIEWS
            .iter()
            .map(|(name, view)| (*name, without_indentation(view)))
            .collect()
    })
}

/// A value as EJS writes it, `escapeXML(String(value))`: null and undefined
/// as nothing, and `& < > " '` escaped (never `/`, as minijinja's own does).
pub fn write_as_ejs(
    out: &mut Output<'_>,
    state: &State<'_, '_>,
    value: &Value,
) -> Result<(), Error> {
    if value.is_safe() || !matches!(state.auto_escape(), AutoEscape::Html) {
        return minijinja::escape_formatter(out, state, value);
    }
    let text = if value.is_none() || value.is_undefined() {
        String::new()
    } else {
        value.to_string()
    };
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&#34;"),
            '\'' => escaped.push_str("&#39;"),
            other => escaped.push(other),
        }
    }
    out.write_str(&escaped).map_err(Error::from)
}

impl DocsLocaleStrings {
    /// The dictionary of one of the translatable sections.
    fn section(&self, name: &str) -> &HashMap<String, String> {
        match name {
            "ui" => &self.ui,
            "navSections" => &self.nav_sections,
            "navGroups" => &self.nav_groups,
            _ => &self.nav_links,
        }
    }
}

/// `key` (`section.name`) in `lang`, as Node's makeT reads it: the language's
/// own words, else English's (even empty), else the key as written; a key of
/// no translatable section is itself. French words keep each mark on the line
/// of its word (Common/Types/NoBreakSpaces.ts).
pub fn translate(locales: &HashMap<String, DocsLocaleStrings>, lang: &str, key: &str) -> String {
    let Some((section, name)) = key.split_once('.') else {
        return key.to_string();
    };
    if !TRANSLATABLE_SECTIONS.contains(&section) {
        return key.to_string();
    }
    let lang = if is_supported_docs_language(lang) {
        lang
    } else {
        DEFAULT_DOCS_LANGUAGE
    };
    let find = |code: &str| locales.get(code)?.section(section).get(name).cloned();
    let english = find(DEFAULT_DOCS_LANGUAGE);
    match find(lang).filter(|words| !words.is_empty()) {
        Some(words) if lang == "fr" && english.as_ref() != Some(&words) => {
            apply_french_nbsp_in_html(&words)
        }
        Some(words) => words,
        None => english.unwrap_or_else(|| key.to_string()),
    }
}

/// A docs address with `lang`'s prefix, as Node's localizeDocsUrl writes a
/// nav link's: a language it names already is replaced, and an address
/// outside the docs is left as it is.
pub fn localize_docs_url(url: &str, lang: &str) -> String {
    let Some(rest) = url.strip_prefix("/docs/") else {
        return url.to_string();
    };
    let lang = if is_supported_docs_language(lang) {
        lang
    } else {
        DEFAULT_DOCS_LANGUAGE
    };
    let first = rest.split('/').next().unwrap_or_default();
    let rest = if is_supported_docs_language(first) {
        rest.get(first.len() + 1..).unwrap_or_default()
    } else {
        rest
    };
    format!("/docs/{lang}/{rest}")
}

/// The plain document icon, for a group without one of its own (`DOCS_DEFAULT_ICON`).
pub const DOCS_DEFAULT_ICON: &str = r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M9 12h6m-6 4h6m2 5H7a2 2 0 01-2-2V5a2 2 0 012-2h5.586a1 1 0 01.707.293l5.414 5.414a1 1 0 01.293.707V19a2 2 0 01-2 2z"/>"#;

/// The icon of a card whose link leaves the docs (`DOCS_EXTERNAL_LINK_ICON`).
const EXTERNAL_LINK_ICON: &str = r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M10 6H6a2 2 0 00-2 2v10a2 2 0 002 2h10a2 2 0 002-2v-4M14 4h6m0 0v6m0-6L10 14"/>"#;

/// The icon of a card that goes to a section of its own page (`DOCS_SECTION_LINK_ICON`).
const SECTION_LINK_ICON: &str = r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M7 20l4-16m2 16l4-16M6 9h14M4 15h14"/>"#;

/// The pages of groups of many topics whose cards have the icon of another group, so that cards
/// beside each other differ (Render.ts `CARD_PAGE_ICON_GROUPS`).
const CARD_PAGE_ICON_GROUPS: [(&str, &str); 9] = [
    ("guides/website-down", "Monitor"),
    ("guides/paging", "On-Call"),
    ("guides/status-page", "Status Pages"),
    ("introduction/quickstart", "App Platforms"),
    ("introduction/core-concepts", "Inventory"),
    ("introduction/glossary", "Runbooks"),
    ("introduction/which-one", "Moving to OneUptime"),
    ("introduction/home", "Dashboards"),
    ("installation/docker-compose", "Crossplane Provider"),
];

/// Where a card's icon goes, as `extensions` leaves it.
const CARD_ICON: &str = r#"<span class="docs-card__icon" aria-hidden="true">"#;

/// `article`, a page drawn for readers in `lang`, with an icon on each of its cards.
pub(super) fn with_card_icons(article: &str, lang: &str, nav: &[DocsNavGroup]) -> String {
    let mut drawn = String::with_capacity(article.len());
    let mut rest = article;
    while let Some(at) = rest.find(CARD_ICON) {
        let (before, after) = rest.split_at(at + CARD_ICON.len());
        let card = rest[..at].rfind('<').map_or("", |start| &rest[start..at]);
        let href = card
            .strip_prefix(r#"<a class="docs-card" href=""#)
            .and_then(|href| href.split('"').next());
        let icon = href.map_or(DOCS_DEFAULT_ICON, |href| card_icon(href, lang, nav));
        drawn.push_str(before);
        drawn.push_str(
            r#"<svg fill="none" stroke="currentColor" viewBox="0 0 24 24" aria-hidden="true">"#,
        );
        drawn.push_str(icon);
        drawn.push_str("</svg>");
        rest = after;
    }
    drawn.push_str(rest);
    drawn
}

/// The icon of a card that goes to `href`, on a page for readers in `lang` (Render.ts
/// `iconForCard`): that of the nav group which lists the page, or a page of its category.
fn card_icon(href: &str, lang: &str, nav: &[DocsNavGroup]) -> &'static str {
    let href = href.to_lowercase();
    if href.starts_with("http://") || href.starts_with("https://") {
        return EXTERNAL_LINK_ICON;
    }
    if href.starts_with('#') {
        return SECTION_LINK_ICON;
    }
    let path = href.split(['?', '#']).next().unwrap_or_default();
    let Some(page) = path.strip_prefix(&format!("/docs/{}/", lang.to_lowercase())) else {
        return DOCS_DEFAULT_ICON;
    };
    let own = CARD_PAGE_ICON_GROUPS.iter().find(|(path, _)| *path == page);
    if let Some((_, group)) = own {
        return docs_nav_icon(group);
    }
    let group_with = |is_wanted: &dyn Fn(&str) -> bool| {
        let has_it = |group: &&DocsNavGroup| {
            let mut links = group.links.iter();
            links.any(|link| is_wanted(&link.url.to_lowercase()))
        };
        nav.iter().find(has_it)
    };
    let address = format!("/docs/{page}");
    let category = format!("/docs/{}/", page.split('/').next().unwrap_or_default());
    group_with(&|url| url == address)
        .or_else(|| group_with(&|url| url.starts_with(&category)))
        .map_or(DOCS_DEFAULT_ICON, |group| docs_nav_icon(&group.title))
}

/// Each docs group's icon by its English title (Utils/NavIcons.ts `getDocsNavIcon`): the
/// inner markup of a 24x24 outline drawing, so a group keeps its icon in every language and
/// wherever the nav puts it. Written from NavIcons.ts, in its order.
pub fn docs_nav_icon(title: &str) -> &'static str {
    let icon = DOCS_NAV_ICONS.iter().find(|(group, _)| *group == title);
    icon.map_or(DOCS_DEFAULT_ICON, |(_, icon)| icon)
}

/// Each icon by its group's English title, in NavIcons.ts's order.
const DOCS_NAV_ICONS: &[(&str, &str)] = &[
    (
        "Introduction",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M13 16h-1v-4h-1m1-4h.01M21 12a9 9 0 11-18 0 9 9 0 0118 0z"/>"#,
    ),
    (
        "Guides",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M3 21v-4m0 0V5a2 2 0 012-2h6.5l1 1H21l-3 6 3 6h-8.5l-1-1H5a2 2 0 00-2 2zm9-13.5V9"/>"#,
    ),
    (
        "Moving to OneUptime",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M8 7h12m0 0l-4-4m4 4l-4 4m0 6H4m0 0l4 4m-4-4l4-4"/>"#,
    ),
    (
        "Installation",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M4 16v1a3 3 0 003 3h10a3 3 0 003-3v-1m-4-4l-4 4m0 0l-4-4m4 4V4"/>"#,
    ),
    (
        "Mobile & Desktop Apps",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M12 18h.01M8 21h8a2 2 0 002-2V5a2 2 0 00-2-2H8a2 2 0 00-2 2v14a2 2 0 002 2z"/>"#,
    ),
    (
        "Configuration",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M10.325 4.317c.426-1.756 2.924-1.756 3.35 0a1.724 1.724 0 002.573 1.066c1.543-.94 3.31.826 2.37 2.37a1.724 1.724 0 001.066 2.573c1.756.426 1.756 2.924 0 3.35a1.724 1.724 0 00-1.066 2.573c.94 1.543-.826 3.31-2.37 2.37a1.724 1.724 0 00-2.573 1.066c-.426 1.756-2.924 1.756-3.35 0a1.724 1.724 0 00-2.573-1.066c-1.543.94-3.31-.826-2.37-2.37a1.724 1.724 0 00-1.066-2.573c-1.756-.426-1.756-2.924 0-3.35a1.724 1.724 0 001.066-2.573c-.94-1.543.826-3.31 2.37-2.37.996.608 2.296.07 2.572-1.065z"/><path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M15 12a3 3 0 11-6 0 3 3 0 016 0z"/>"#,
    ),
    (
        "Emails",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M3 8l7.89 5.26a2 2 0 002.22 0L21 8M5 19h14a2 2 0 002-2V7a2 2 0 00-2-2H5a2 2 0 00-2 2v10a2 2 0 002 2z"/>"#,
    ),
    (
        "Identity",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M15 7a2 2 0 012 2m4 0a6 6 0 01-7.743 5.743L11 17H9v2H7v2H4a1 1 0 01-1-1v-2.586a1 1 0 01.293-.707l5.964-5.964A6 6 0 1121 9z"/>"#,
    ),
    (
        "Users & Permissions",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M16 21v-2a4 4 0 00-4-4H6a4 4 0 00-4 4v2m20 0v-2a4 4 0 00-3-3.87M16 3.13a4 4 0 010 7.75"/><circle cx="9" cy="7" r="4" stroke-width="2"/>"#,
    ),
    (
        "Terraform Provider",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M19 11H5m14 0a2 2 0 012 2v6a2 2 0 01-2 2H5a2 2 0 01-2-2v-6a2 2 0 012-2m14 0V9a2 2 0 00-2-2M5 11V9a2 2 0 012-2m0 0V5a2 2 0 012-2h6a2 2 0 012 2v2M7 7h10"/>"#,
    ),
    (
        "Crossplane Provider",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M20 7l-8-4-8 4m16 0l-8 4m8-4v10l-8 4m0-10L4 7m8 4v10M4 7v10l8 4"/>"#,
    ),
    (
        "CLI",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M8 9l3 3-3 3m5 0h3M5 20h14a2 2 0 002-2V6a2 2 0 00-2-2H5a2 2 0 00-2 2v12a2 2 0 002 2z"/>"#,
    ),
    (
        "Monitor",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M9 19v-6a2 2 0 00-2-2H5a2 2 0 00-2 2v6a2 2 0 002 2h2a2 2 0 002-2zm0 0V9a2 2 0 012-2h2a2 2 0 012 2v10m-6 0a2 2 0 002 2h2a2 2 0 002-2m0 0V5a2 2 0 012-2h2a2 2 0 012 2v14a2 2 0 01-2 2h-2a2 2 0 01-2-2z"/>"#,
    ),
    (
        "SLOs",
        r#"<circle cx="12" cy="12" r="9" stroke-width="2"/><circle cx="12" cy="12" r="5" stroke-width="2"/><circle cx="12" cy="12" r="1" stroke-width="2"/>"#,
    ),
    (
        "Incidents",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M12 9v4m0 4h.01M10.27 4a2 2 0 013.46 0l8 14A2 2 0 0120 21H4a2 2 0 01-1.73-3l8-14z"/>"#,
    ),
    (
        "On-Call",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M3 5a2 2 0 012-2h3.28a1 1 0 01.948.684l1.498 4.493a1 1 0 01-.502 1.21l-2.257 1.13a11.042 11.042 0 005.516 5.516l1.13-2.257a1 1 0 011.21-.502l4.493 1.498a1 1 0 01.684.949V19a2 2 0 01-2 2h-1C9.716 21 3 14.284 3 6V5z"/>"#,
    ),
    (
        "Runbooks",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M12 5v16m0-16C9 3 5 3 2 4v16c3-1 7-1 10 1m0-16c3-2 7-2 10-1v16c-3-1-7-1-10 1"/>"#,
    ),
    (
        "Forms",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M9 5H7a2 2 0 00-2 2v12a2 2 0 002 2h10a2 2 0 002-2V7a2 2 0 00-2-2h-2M9 5a2 2 0 002 2h2a2 2 0 002-2M9 5a2 2 0 012-2h2a2 2 0 012 2m-3 7h3m-3 4h3m-6-4h.01M9 16h.01"/>"#,
    ),
    (
        "Workflows",
        r#"<rect x="9" y="2" width="6" height="6" rx="1" stroke-width="2"/><rect x="2" y="16" width="6" height="6" rx="1" stroke-width="2"/><rect x="16" y="16" width="6" height="6" rx="1" stroke-width="2"/><path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M12 8v4m-7 4v-4h14v4"/>"#,
    ),
    (
        "Dashboards",
        r#"<rect x="3" y="3" width="7" height="7" rx="1" stroke-width="2"/><rect x="14" y="3" width="7" height="7" rx="1" stroke-width="2"/><rect x="3" y="14" width="7" height="7" rx="1" stroke-width="2"/><rect x="14" y="14" width="7" height="7" rx="1" stroke-width="2"/>"#,
    ),
    (
        "Status Pages",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M9 12l2 2 4-4m6 2a9 9 0 11-18 0 9 9 0 0118 0z"/>"#,
    ),
    (
        "Workspace Connections",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M13.828 10.172a4 4 0 00-5.656 0l-4 4a4 4 0 105.656 5.656l1.102-1.101m-.758-4.899a4 4 0 005.656 0l4-4a4 4 0 00-5.656-5.656l-1.1 1.1"/>"#,
    ),
    (
        "Integrations",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M8 3v5m8-5v5M6 8h12v4a6 6 0 01-12 0V8zm6 10v4"/>"#,
    ),
    (
        "Probe",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M21 12a9 9 0 01-9 9m9-9a9 9 0 00-9-9m9 9H3m9 9a9 9 0 01-9-9m9 9c1.657 0 3-4.03 3-9s-1.343-9-3-9m0 18c-1.657 0-3-4.03-3-9s1.343-9 3-9m-9 9a9 9 0 019-9"/>"#,
    ),
    (
        "Inventory",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M12 3l9 5v8l-9 5-9-5V8l9-5zm0 10v8M3 8l9 5 9-5M7.5 5.5l9 5"/>"#,
    ),
    (
        "Telemetry",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M7 12l3-3 3 3 4-4M8 21l4-4 4 4M3 4h18M4 4h16v12a1 1 0 01-1 1H5a1 1 0 01-1-1V4z"/>"#,
    ),
    (
        "Real User Monitoring",
        r#"<rect x="2" y="3" width="20" height="18" rx="2" stroke-width="2"/><path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M2 7h20M8 18a4 4 0 018 0"/><circle cx="12" cy="12" r="2" stroke-width="2"/>"#,
    ),
    (
        "AI",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M9.75 17L9 20l-1 1h8l-1-1-.75-3M3 13h18M5 17h14a2 2 0 002-2V5a2 2 0 00-2-2H5a2 2 0 00-2 2v10a2 2 0 002 2z"/>"#,
    ),
    (
        "API Reference",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M10 20l4-16m4 4l4 4-4 4M6 16l-4-4 4-4"/>"#,
    ),
    (
        "Self Hosted",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M5 12h14M5 12a2 2 0 01-2-2V6a2 2 0 012-2h14a2 2 0 012 2v4a2 2 0 01-2 2M5 12a2 2 0 00-2 2v4a2 2 0 002 2h14a2 2 0 002-2v-4a2 2 0 00-2-2m-2-4h.01M17 16h.01"/>"#,
    ),
    (
        "Infrastructure Monitors",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M9 3v2m6-2v2M9 19v2m6-2v2M5 9H3m2 6H3m18-6h-2m2 6h-2M7 19h10a2 2 0 002-2V7a2 2 0 00-2-2H7a2 2 0 00-2 2v10a2 2 0 002 2zM9 9h6v6H9V9z"/>"#,
    ),
    (
        "Telemetry Monitors",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M13 7h8m0 0v8m0-8l-8 8-4-4-6 6"/>"#,
    ),
    (
        "Infrastructure Agents",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M6 5c7.18 0 13 5.82 13 13M6 11a7 7 0 017 7m-6 0a1 1 0 11-2 0 1 1 0 012 0z"/>"#,
    ),
    (
        "App Platforms",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M15.59 14.37a6 6 0 0 1-5.84 7.38v-4.8m5.84-2.58a14.98 14.98 0 0 0 6.16-12.12A14.98 14.98 0 0 0 9.631 8.41m5.96 5.96a14.926 14.926 0 0 1-5.841 2.58m-.119-8.54a6 6 0 0 0-7.381 5.84h4.8m2.581-5.84a14.927 14.927 0 0 0-2.58 5.84m2.699 2.7c-.103.021-.207.041-.311.06a15.09 15.09 0 0 1-2.448-2.448 14.9 14.9 0 0 1 .06-.312m-2.24 2.39a4.493 4.493 0 0 0-1.757 4.306 4.493 4.493 0 0 0 4.306-1.758M16.5 9a1.5 1.5 0 1 1-3 0 1.5 1.5 0 0 1 3 0Z"/>"#,
    ),
    (
        "Cloud",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M3 15a4 4 0 004 4h9a5 5 0 10-.1-9.999 5.002 5.002 0 10-9.78 2.096A4.001 4.001 0 003 15z"/>"#,
    ),
    (
        "AI Observability",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M5 3v4M3 5h4M6 17v4m-2-2h4m5-16l2.286 6.857L21 12l-5.714 2.143L13 21l-2.286-6.857L5 12l5.714-2.143L13 3z"/>"#,
    ),
    (
        "Security",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M9 12l2 2 4-4m5.618-4.016A11.955 11.955 0 0112 2.944a11.955 11.955 0 01-8.618 3.04A12.02 12.02 0 003 9c0 5.591 3.824 10.29 9 11.622 5.176-1.332 9-6.03 9-11.622 0-1.042-.133-2.052-.382-3.016z"/>"#,
    ),
    (
        "Data Security",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M12 15v2m-6 4h12a2 2 0 002-2v-6a2 2 0 00-2-2H6a2 2 0 00-2 2v6a2 2 0 002 2zm10-10V7a4 4 0 00-8 0v4h8z"/>"#,
    ),
    (
        "Data Observability",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M4 7c0 1.657 3.582 3 8 3s8-1.343 8-3M4 7c0-1.657 3.582-3 8-3s8 1.343 8 3M4 7v10c0 1.657 3.582 3 8 3m8-13v5M8 15h2l1.5-3 2 6 1.5-3h3"/>"#,
    ),
    (
        "Notifications",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M20 13V6a2 2 0 00-2-2H6a2 2 0 00-2 2v7m16 0v5a2 2 0 01-2 2H6a2 2 0 01-2-2v-5m16 0h-2.586a1 1 0 00-.707.293l-2.414 2.414a1 1 0 01-.707.293h-3.172a1 1 0 01-.707-.293l-2.414-2.414A1 1 0 006.586 13H4"/>"#,
    ),
    (
        "Alerts",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M15 17h5l-1.405-1.405A2.032 2.032 0 0118 14.158V11a6.002 6.002 0 00-4-5.659V5a2 2 0 10-4 0v.341C7.67 6.165 6 8.388 6 11v3.159c0 .538-.214 1.055-.595 1.436L4 17h5m6 0v1a3 3 0 11-6 0v-1m6 0H9"/>"#,
    ),
    (
        "Scheduled Maintenance",
        r#"<path stroke-linecap="round" stroke-linejoin="round" stroke-width="2" d="M8 7V3m8 4V3m-9 8h10M5 21h14a2 2 0 002-2V7a2 2 0 00-2-2H5a2 2 0 00-2 2v12a2 2 0 002 2z"/>"#,
    ),
];

/// A link of the nav, in the reader's language.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NavRunLink {
    /// Its translated title.
    pub title: String,
    /// Its address in the reader's language.
    pub url: String,
}

/// A group of the nav, in the reader's language.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NavRunGroup {
    /// Its place in the nav, which names its list (`sidebar-group-<index>`).
    pub index: usize,
    /// Its English title.
    pub key: String,
    /// Its translated title.
    pub title: String,
    /// Its icon (Utils/NavIcons.ts).
    pub icon: &'static str,
    /// Its links.
    pub links: Vec<NavRunLink>,
}

/// Consecutive groups of one section, listed together under its title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NavRun {
    /// The section's translated title.
    pub title: String,
    /// Its groups.
    pub groups: Vec<NavRunGroup>,
}

/// The nav in `lang` (Utils/I18n.ts getLocalizedNav), its consecutive
/// groups of one section in one run (Views/Partials/Nav.ejs).
pub fn nav_runs(
    nav: &[DocsNavGroup],
    locales: &HashMap<String, DocsLocaleStrings>,
    lang: &str,
) -> Vec<NavRun> {
    let mut runs: Vec<(&str, NavRun)> = Vec::new();
    for (index, group) in nav.iter().enumerate() {
        let links = group
            .links
            .iter()
            .map(|link| NavRunLink {
                title: translate(locales, lang, &format!("navLinks.{}", link.title)),
                url: localize_docs_url(&link.url, lang),
            })
            .collect();
        let localized = NavRunGroup {
            index,
            key: group.title.clone(),
            title: translate(locales, lang, &format!("navGroups.{}", group.title)),
            icon: docs_nav_icon(&group.title),
            links,
        };
        match runs.last_mut() {
            Some((section, run)) if *section == group.section => run.groups.push(localized),
            _ => {
                let title = translate(locales, lang, &format!("navSections.{}", group.section));
                let groups = vec![localized];
                runs.push((&group.section, NavRun { title, groups }));
            }
        }
    }
    runs.into_iter().map(|(_, run)| run).collect()
}

/// A new GitHub issue about a docs page, its title and address filled in
/// (DocsFeedback.ts getGitHubIssueUrl, NewGitHubIssue.ts): in English, the
/// page named by its English nav title.
pub fn docs_github_issue_url(page: &str, title: &str, lang: &str) -> String {
    let body = format!("Page: /docs/{lang}/{page}\n\nWhat was missing, wrong or hard to follow?\n");
    let title = format!("Docs: {title}");
    format!(
        "https://github.com/OneUptime/oneuptime/issues/new?labels=documentation&title={}&body={}",
        percent_encoding::utf8_percent_encode(&title, URI_COMPONENT),
        percent_encoding::utf8_percent_encode(&body, URI_COMPONENT)
    )
}

/// A page's link, in the reader's language.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PageLink {
    /// Its translated title.
    pub title: String,
    /// Its address in the reader's language.
    pub url: String,
}

/// A page's category, in the reader's language.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PageCategory {
    /// Its translated title.
    pub title: String,
    /// Where it opens: its first page, in the reader's language.
    pub url: Option<String>,
}

/// The title of the category of a page the pager leads to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PagerCategory {
    /// Its translated title.
    pub title: String,
}

/// A page before or after this one (Index.ts translateFlatLink).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PagerLink {
    /// The page.
    pub link: PageLink,
    /// Its category.
    pub category: PagerCategory,
}

/// "Was this page helpful?" (DocsFeedback.ts getPageFeedback).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageFeedback {
    /// The page, `category/page`.
    pub page: String,
    /// Where an answer goes: `send`, `keep` or `local`.
    pub mode: String,
    /// The GitHub issue a no offers.
    pub github_issue_url: Option<String>,
}

/// One of a page's translations (Utils/Seo.ts `DocsAlternateLink`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AlternateLink {
    /// Its language, or `x-default`.
    pub hreflang: String,
    /// Its address.
    pub href: String,
}

/// What a docs view is drawn with: what Index.ts hands `Index` and `NotFound`.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocsPageView {
    /// The page's language.
    pub lang: String,
    /// Its direction, `ltr` or `rtl`.
    pub dir: &'static str,
    /// The nav, in its language.
    pub nav_runs: Vec<NavRun>,
    /// The languages the reader may switch to.
    pub supported_languages: &'static [DocsLanguage],
    /// The page's own address.
    pub current_path: String,
    /// Whether a search that finds nothing is reported.
    pub search_report: bool,
    /// Whether the page loads Google Tag Manager.
    pub enable_google_tag_manager: bool,
    /// The compiled Tailwind stylesheet, where the image has one.
    pub tailwind_stylesheet_href: Option<String>,
    /// The page's category.
    pub category: Option<PageCategory>,
    /// The page's own link.
    pub link: Option<PageLink>,
    /// The page's canonical address.
    pub canonical_url: Option<String>,
    /// Its translations' addresses.
    pub alternate_links: Vec<AlternateLink>,
    /// What it is about, for search engines and link previews.
    pub page_description: Option<String>,
    /// The article, as HTML.
    pub content: Option<String>,
    /// The article's own language.
    pub content_lang: Option<String>,
    /// The article's direction.
    pub content_dir: Option<&'static str>,
    /// The page as Markdown.
    pub markdown_url: Option<String>,
    /// The page's file, `category/page`.
    pub github_path: Option<String>,
    /// Whether the page is the docs' hub, their first page.
    pub is_docs_hub: bool,
    /// "Was this page helpful?".
    pub feedback: Option<PageFeedback>,
    /// The page before this one.
    pub prev_link: Option<PagerLink>,
    /// The page after this one.
    pub next_link: Option<PagerLink>,
    /// What the page links to for help (`helpLinks`): the server's Help and Support settings,
    /// or none, and the page links to what it always did.
    pub help_links: Option<crate::site_links::DocsSiteLinks>,
}

/// Where the docs' compiled Tailwind stylesheet is linked from
/// (Utils/DocsTailwind.ts, the `docs` site's `hrefPrefix`).
pub const DOCS_TAILWIND_PREFIX: &str = "/docs/tailwind/";

/// Whether `name` is a compiled Tailwind stylesheet's
/// (TailwindStylesheet.ts `tailwind.<12 hex digits>.css`).
pub fn is_tailwind_stylesheet_name(name: &str) -> bool {
    name.strip_prefix("tailwind.")
        .and_then(|rest| rest.strip_suffix(".css"))
        .is_some_and(|hash| {
            hash.len() == 12
                && hash
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
}

/// The docs' compiled Tailwind stylesheet (TailwindStylesheet.ts).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocsTailwindStylesheet {
    /// The folder the build wrote it in.
    pub directory: PathBuf,
    /// Its file's name, `tailwind.<hash>.css`.
    pub name: String,
}

impl DocsTailwindStylesheet {
    /// The stylesheet the build wrote in `directory` (findTailwindStylesheet):
    /// none where it wrote none, or more than one.
    pub fn find(directory: &Path) -> Option<Self> {
        let names: Vec<String> = std::fs::read_dir(directory)
            .ok()?
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .filter(|name| is_tailwind_stylesheet_name(name))
            .collect();
        match names.as_slice() {
            [only] => Some(Self {
                directory: directory.to_path_buf(),
                name: only.clone(),
            }),
            _ => None,
        }
    }

    /// The address the pages link it at.
    pub fn href(&self) -> String {
        format!("{DOCS_TAILWIND_PREFIX}{}", self.name)
    }
}

/// What a file's version was read from: its size and change time.
type FileStamp = (u64, Option<SystemTime>);

/// The addresses of the docs' own files (Utils/DocsStaticAssets.ts): a file
/// of a folder named by content is addressed with its version, the first 12
/// hex digits of its SHA-256, kept until the file changes.
#[derive(Debug, Default)]
pub struct DocsStaticUrls {
    root: Option<PathBuf>,
    versions: Mutex<HashMap<PathBuf, (FileStamp, String)>>,
}

impl DocsStaticUrls {
    /// The addresses of the files under `root`.
    pub fn new(root: Option<PathBuf>) -> Self {
        Self {
            root,
            versions: Mutex::new(HashMap::new()),
        }
    }

    /// `asset` (`/css/style.css`)'s address: `/docs/static/<asset>`, with
    /// `?v=<version>` where its folder is one named by content and the file
    /// is there.
    pub fn url(&self, asset: &str) -> String {
        let relative = asset.trim_start_matches('/');
        let plain = format!("/docs/static/{relative}");
        let inside = Path::new(relative)
            .components()
            .all(|part| matches!(part, Component::Normal(_)));
        let folder = relative.split('/').next().unwrap_or_default();
        let versioned = inside && VERSIONED_FOLDERS.contains(&folder);
        let file = self
            .root
            .as_ref()
            .filter(|_| versioned)
            .map(|root| root.join(relative));
        match file.and_then(|file| self.version_of(&file)) {
            Some(version) => format!("{plain}?v={version}"),
            None => plain,
        }
    }

    /// The version of the file at `file`, read again once it has changed.
    pub(super) fn version_of(&self, file: &Path) -> Option<String> {
        let metadata = std::fs::metadata(file).ok().filter(|meta| meta.is_file())?;
        let stamp = (metadata.len(), metadata.modified().ok());
        {
            let versions = self.versions.lock();
            if let Some((_, version)) = versions.get(file).filter(|(known, _)| *known == stamp) {
                return Some(version.clone());
            }
        }
        let bytes = std::fs::read(file).ok()?;
        let version = hex::encode(&Sha256::digest(&bytes)[..6]);
        self.versions
            .lock()
            .insert(file.to_path_buf(), (stamp, version.clone()));
        Some(version)
    }
}

/// The views, with what they call.
pub struct DocsViews {
    env: Environment<'static>,
}

impl std::fmt::Debug for DocsViews {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DocsViews { .. }")
    }
}

impl DocsViews {
    /// The views, translating with `locales` and addressing the files of `statics`.
    pub fn new(
        locales: Arc<HashMap<String, DocsLocaleStrings>>,
        statics: Arc<DocsStaticUrls>,
    ) -> Self {
        let mut env = Environment::new();
        env.set_trim_blocks(true);
        env.set_formatter(write_as_ejs);
        env.add_function("t", move |state: &State<'_, '_>, key: &str| {
            let lang = state.lookup("lang").map(|lang| lang.to_string());
            translate(&locales, &lang.unwrap_or_default(), key)
        });
        env.add_function("docs_static", move |asset: &str| statics.url(asset));
        for (name, view) in prepared_views() {
            // The views are this crate's own, and its tests draw each one.
            let _ = env.add_template(name, view);
        }
        Self { env }
    }

    /// `view` drawn for `page`, or none where it cannot be.
    pub fn render(&self, view: &str, page: &DocsPageView) -> Option<String> {
        let template = self.env.get_template(view).ok()?;
        template.render(Value::from_serialize(page)).ok()
    }
}
