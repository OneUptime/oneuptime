//! A frontend's page as the image holds it, and what each request writes
//! into it.
//!
//! Node renders a frontend's `views/index.ejs` for each request, with what
//! that request names: the environment, and a status page's or a public
//! dashboard's own title, theme, language and the rest. The image holds the
//! view rendered once (`rust/crates/ou-app/frontend/render-pages.js`), with
//! a marker in each of those places ([`Slot`]): text EJS writes as it is,
//! and which the image's build checks lands where the view writes the value.
//! Writing a request's values in place of the markers, escaped as EJS's
//! `<%= %>` escapes them, writes the page Node renders.
//!
//! The markers are found once, as a page is read, and a page is written in
//! one pass over them: a value holding a marker's text is written as it is,
//! never read as a marker.

use std::path::Path;

use super::ENVIRONMENT_PLACEHOLDER;

/// A place in a page where each request's value is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Slot {
    /// The frontend's environment script (`frontendEnvironmentScript`).
    Environment,
    /// The page's title (`title`).
    Title,
    /// Its description (`description`).
    Description,
    /// A status page's favicon (`faviconUrl`).
    FaviconUrl,
    /// A status page's language (`lang`).
    Lang,
    /// A status page's reading direction (`dir`): `ltr` or `rtl`.
    Dir,
    /// A status page's RSS feed (`rssFeedPath`).
    RssFeedPath,
    /// The theme as the page's `<html>` names it (`setting` of the theme head).
    ThemeSetting,
    /// The `class` attribute a dark page's `<html>` carries, or nothing
    /// (`htmlClassName` of the theme head).
    ThemeClassAttribute,
    /// The colour scheme the page is drawn in before its stylesheets load
    /// (`colorScheme` of the theme head).
    ColorScheme,
    /// The browser's colour for the page (`themeColor` of the theme head).
    ThemeColor,
    /// A status page's visual theme (`statusPageStyle`).
    Style,
    /// What a status page tells its app of the page at its address
    /// (`statusPageBootstrapJson`), written as it is.
    Bootstrap,
    /// The title of a form's page on its own domain (`formDomainPageTitle`).
    FormDomainPageTitle,
    /// The installation's product name (`productName`, defaults to `"OneUptime"`).
    ProductName,
    /// The installation's meta description (custom product name when renamed, otherwise default).
    ProductDescription,
    /// The installation's custom browser tab favicon URL (`productFaviconUrl`).
    ProductFaviconUrl,
}

impl Slot {
    /// Every slot.
    pub const ALL: [Self; 17] = [
        Self::Environment,
        Self::Title,
        Self::Description,
        Self::FaviconUrl,
        Self::Lang,
        Self::Dir,
        Self::RssFeedPath,
        Self::ThemeSetting,
        Self::ThemeClassAttribute,
        Self::ColorScheme,
        Self::ThemeColor,
        Self::Style,
        Self::Bootstrap,
        Self::FormDomainPageTitle,
        Self::ProductName,
        Self::ProductDescription,
        Self::ProductFaviconUrl,
    ];

    /// The marker the image's page holds in its place (render-pages.js's
    /// `SLOTS`).
    pub fn marker(self) -> &'static str {
        match self {
            Self::Environment => ENVIRONMENT_PLACEHOLDER,
            Self::Title => "__OU_PAGE_TITLE__",
            Self::Description => "__OU_PAGE_DESCRIPTION__",
            Self::FaviconUrl => "__OU_PAGE_FAVICON_URL__",
            Self::Lang => "__OU_PAGE_LANG__",
            Self::Dir => "__OU_PAGE_DIR__",
            Self::RssFeedPath => "__OU_PAGE_RSS_FEED_PATH__",
            Self::ThemeSetting => "__OU_PAGE_THEME_SETTING__",
            Self::ThemeClassAttribute => "__OU_PAGE_THEME_CLASS_ATTRIBUTE__",
            Self::ColorScheme => "__OU_PAGE_COLOR_SCHEME__",
            Self::ThemeColor => "__OU_PAGE_THEME_COLOR__",
            Self::Style => "__OU_PAGE_STYLE__",
            Self::Bootstrap => "__OU_PAGE_BOOTSTRAP__",
            Self::FormDomainPageTitle => "__OU_FORM_DOMAIN_PAGE_TITLE__",
            Self::ProductName => "__OU_PRODUCT_NAME__",
            Self::ProductDescription => "__OU_PRODUCT_DESCRIPTION__",
            Self::ProductFaviconUrl => "__OU_PRODUCT_FAVICON_URL__",
        }
    }
}

/// Default meta description rendered when the installation uses the default product name.
pub const DEFAULT_PRODUCT_DESCRIPTION: &str =
    "OneUptime - the complete open-source observability platform.";

/// A piece of a page: text sent as it is, or a slot.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    Text(String),
    Slot(Slot),
}

/// A rendered page, and where each request's values go into it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    parts: Vec<Part>,
}

impl Page {
    /// The page `html`, with a [`Slot::marker`] wherever a value goes.
    pub fn new(html: String) -> Self {
        let mut found: Vec<(usize, Slot)> = Slot::ALL
            .iter()
            .flat_map(|&slot| {
                html.match_indices(slot.marker())
                    .map(move |(at, _)| (at, slot))
            })
            .collect();
        found.sort_by_key(|&(at, _)| at);
        let mut parts = Vec::with_capacity(2 * found.len() + 1);
        let text = |parts: &mut Vec<Part>, from: usize, to: Option<usize>| {
            let piece = match to {
                Some(to) => html.get(from..to),
                None => html.get(from..),
            };
            if let Some(piece) = piece.filter(|piece| !piece.is_empty()) {
                parts.push(Part::Text(piece.to_string()));
            }
        };
        let mut from = 0;
        for (at, slot) in found {
            // The markers end as they begin, with `__`, so one can start
            // inside the one before: that one is the slot, the rest text.
            if at < from {
                continue;
            }
            text(&mut parts, from, Some(at));
            parts.push(Part::Slot(slot));
            from = at + slot.marker().len();
        }
        text(&mut parts, from, None);
        Self { parts }
    }

    /// Reads the page at `path`, if there is one.
    pub fn read(path: &Path) -> Option<Self> {
        std::fs::read_to_string(path).ok().map(Self::new)
    }

    /// Whether the page has a place for `slot`'s value.
    pub fn has(&self, slot: Slot) -> bool {
        self.parts.contains(&Part::Slot(slot))
    }

    /// The page, with what `write` writes for each slot in its place.
    pub fn render(&self, mut write: impl FnMut(Slot, &mut String)) -> String {
        let length = self
            .parts
            .iter()
            .map(|part| match part {
                Part::Text(text) => text.len(),
                Part::Slot(_) => 0,
            })
            .sum::<usize>();
        let mut html = String::with_capacity(length + 4096);
        for part in &self.parts {
            match part {
                Part::Text(text) => html.push_str(text),
                Part::Slot(slot) => write(*slot, &mut html),
            }
        }
        html
    }
}

/// Which of a frontend's pages to send.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct PageVariant {
    /// With Google Tag Manager (Node's `enableGoogleTagManager`).
    pub tag_manager: bool,
    /// With the tag that keeps it out of search results (Node's
    /// `isSearchEngineIndexingEnabled: false`).
    pub noindex: bool,
    /// With a status page's bootstrap script (Node's `statusPageBootstrapJson`).
    pub bootstrap: bool,
}

impl PageVariant {
    /// Every variant.
    pub const ALL: [Self; 8] = [
        Self::new(false, false, false),
        Self::new(true, false, false),
        Self::new(false, true, false),
        Self::new(true, true, false),
        Self::new(false, false, true),
        Self::new(true, false, true),
        Self::new(false, true, true),
        Self::new(true, true, true),
    ];

    /// The variant with Tag Manager, the robots tag and the bootstrap as asked.
    pub const fn new(tag_manager: bool, noindex: bool, bootstrap: bool) -> Self {
        Self {
            tag_manager,
            noindex,
            bootstrap,
        }
    }

    /// The file the variant is rendered to (render-pages.js's `pageFile`):
    /// `index.html`, with `.gtm`, `.noindex` and `.bootstrap` for each part
    /// it has.
    pub fn file(self) -> String {
        format!(
            "index{}{}{}.html",
            if self.tag_manager { ".gtm" } else { "" },
            if self.noindex { ".noindex" } else { "" },
            if self.bootstrap { ".bootstrap" } else { "" },
        )
    }

    /// The StatusPage variant rendered with Tailwind's browser runtime
    /// (`tailwindStylesheetHref: null` in `render-pages.js`): `index...tailwind.html`.
    pub fn tailwind_file(self) -> String {
        format!(
            "index{}{}{}.tailwind.html",
            if self.tag_manager { ".gtm" } else { "" },
            if self.noindex { ".noindex" } else { "" },
            if self.bootstrap { ".bootstrap" } else { "" },
        )
    }

    /// The variant rendered with custom product branding (renamed, default favicons):
    /// `index[.gtm].branded.html`.
    pub fn branded_file(self) -> String {
        format!(
            "index{}{}{}.branded.html",
            if self.tag_manager { ".gtm" } else { "" },
            if self.noindex { ".noindex" } else { "" },
            if self.bootstrap { ".bootstrap" } else { "" },
        )
    }

    /// The variant rendered with a custom product favicon (and optional custom name):
    /// `index[.gtm].favicon.html`.
    pub fn favicon_file(self) -> String {
        format!(
            "index{}{}{}.favicon.html",
            if self.tag_manager { ".gtm" } else { "" },
            if self.noindex { ".noindex" } else { "" },
            if self.bootstrap { ".bootstrap" } else { "" },
        )
    }

    /// This variant, then the ones with fewer of its parts, for an image
    /// without it: without Tag Manager first, then without the bootstrap,
    /// then without the robots tag.
    pub fn fallbacks(self) -> impl Iterator<Item = Self> {
        let Self {
            tag_manager,
            noindex,
            bootstrap,
        } = self;
        [
            Self::new(tag_manager, noindex, bootstrap),
            Self::new(false, noindex, bootstrap),
            Self::new(tag_manager, noindex, false),
            Self::new(false, noindex, false),
            Self::new(tag_manager, false, false),
            Self::new(false, false, false),
        ]
        .into_iter()
    }
}

/// The Accounts frontend's page for a form on its own domain: rendered
/// without Tag Manager, as Node renders it (`serveFormDomainPage`).
pub const FORM_DOMAIN_PAGE_FILE: &str = "index.form.html";

/// The Accounts frontend's form-domain page rendered with a custom installation favicon slot.
pub const FORM_DOMAIN_FAVICON_PAGE_FILE: &str = "index.form.favicon.html";

/// Writes `text` as EJS's `<%= %>` writes it (`escapeXML`): `&`, `<`, `>`,
/// `"` and `'` as entities.
pub fn write_escaped(html: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => html.push_str("&amp;"),
            '<' => html.push_str("&lt;"),
            '>' => html.push_str("&gt;"),
            '"' => html.push_str("&#34;"),
            '\'' => html.push_str("&#39;"),
            other => html.push(other),
        }
    }
}

/// What a page's `<head>` is told of its theme (Node's `PublicPageThemeHead`,
/// as `getPublicPageThemeHead` gives it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeHead {
    /// `light`, `dark` or `system`.
    pub setting: &'static str,
    /// `dark` on a dark page; empty on any other.
    pub html_class_name: &'static str,
    /// `dark`, `light dark` (a page that follows the device) or `light`.
    pub color_scheme: &'static str,
    /// The browser's colour for the page.
    pub theme_color: &'static str,
}

/// `PUBLIC_PAGE_THEME_COLORS.light`.
pub const LIGHT_THEME_COLOR: &str = "#f9fafb";

/// `PUBLIC_PAGE_THEME_COLORS.dark`.
pub const DARK_THEME_COLOR: &str = "#0f172a";

impl ThemeHead {
    /// The head of the theme a head setting names (`light`, `dark` or
    /// `system`); the light page's for any other, as
    /// `parsePublicPageTheme` falls back to Light.
    pub fn of(setting: &str) -> Self {
        match setting {
            "dark" => Self {
                setting: "dark",
                html_class_name: "dark",
                color_scheme: "dark",
                theme_color: DARK_THEME_COLOR,
            },
            "system" => Self {
                setting: "system",
                html_class_name: "",
                color_scheme: "light dark",
                theme_color: LIGHT_THEME_COLOR,
            },
            _ => Self {
                setting: "light",
                html_class_name: "",
                color_scheme: "light",
                theme_color: LIGHT_THEME_COLOR,
            },
        }
    }

    /// Writes the theme's value for `slot`, as the views write it; nothing
    /// for a slot that is not the theme's.
    pub fn write(&self, slot: Slot, html: &mut String) {
        match slot {
            Slot::ThemeSetting => write_escaped(html, self.setting),
            // `<% if (themeHead.htmlClassName) { %> class="<%= themeHead.htmlClassName %>"<% } %>`
            Slot::ThemeClassAttribute if !self.html_class_name.is_empty() => {
                html.push_str(" class=\"");
                write_escaped(html, self.html_class_name);
                html.push('"');
            }
            Slot::ColorScheme => write_escaped(html, self.color_scheme),
            Slot::ThemeColor => write_escaped(html, self.theme_color),
            _ => {}
        }
    }
}
