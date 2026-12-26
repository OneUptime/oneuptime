//! What a page is drawn with: what the page itself shows, and the frame round it
//! (`views/index.html`).

use super::catalog::{ReferenceDataType, ReferenceResource};
use super::data_types;
use super::guides::{self, guides_of, GuideSource};
use super::navigation::{NavLocation, NavSection, Navigation, Pager};
use super::resource_page::ResourcePage;
use super::words::ReferenceWords;
use super::{ApiReferenceEngine, NOT_FOUND_PAGE, TAILWIND_PREFIX, TRANSLATED_REFERENCE_PAGES};
use crate::docs::{docs_language_direction, DEFAULT_DOCS_LANGUAGE, SUPPORTED_DOCS_LANGUAGES};
use crate::site_links::{
    ChatKind, ChatLink, DocsSiteLinks, DOCS_DEFAULT_SUPPORT_URL, ONEUPTIME_CHAT_URL,
};
use serde::Serialize;
use serde_json::{json, Value};

/// A page in another language.
#[derive(Debug, Serialize)]
pub(super) struct AlternateLink {
    pub(super) hreflang: &'static str,
    pub(super) href: String,
}

/// What a page tells search engines of its address. A guide is written in every language: it is
/// its own canonical page in each, and lists them all. Any other page is written from the
/// schema's descriptions, which are English: it names its English page.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Seo {
    pub(super) canonical_url: String,
    pub(super) alternate_links: Vec<AlternateLink>,
}

impl Seo {
    /// What `page` in `lang` says on the server at `origin`.
    pub(super) fn of(origin: &str, lang: &str, page: &str) -> Self {
        let in_language = |lang: &str| format!("{origin}/reference/{lang}/{page}");
        if !TRANSLATED_REFERENCE_PAGES.contains(&page) {
            return Self {
                canonical_url: in_language(DEFAULT_DOCS_LANGUAGE),
                alternate_links: Vec::new(),
            };
        }
        let languages = SUPPORTED_DOCS_LANGUAGES
            .iter()
            .map(|language| (language.code, language.code));
        let alternates = languages.chain([("x-default", DEFAULT_DOCS_LANGUAGE)]);
        Self {
            canonical_url: in_language(lang),
            alternate_links: alternates
                .map(|(hreflang, lang)| AlternateLink {
                    hreflang,
                    href: in_language(lang),
                })
                .collect(),
        }
    }
}

/// The links of the top bar that follow the server's Help and Support settings: OneUptime's
/// community Slack, the server's own chat for a signed-in reader, or none; the server's help
/// page, or none; GitHub, unless it is hidden. Without the settings the bar links to what it
/// always did.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TopBar {
    pub(super) chat: Option<ChatLink>,
    pub(super) chat_title: Option<String>,
    pub(super) support_url: Option<String>,
    pub(super) is_support_own: bool,
    pub(super) is_github_shown: bool,
}

impl TopBar {
    pub(super) fn new(words: &ReferenceWords, lang: &str, links: Option<&DocsSiteLinks>) -> Self {
        let chat = match links {
            Some(links) => links.chat.clone(),
            None => Some(ChatLink {
                url: ONEUPTIME_CHAT_URL.to_string(),
                kind: ChatKind::Slack,
                is_one_uptime: true,
            }),
        };
        let chat_title = chat.as_ref().map(|chat| {
            let key = match chat.kind {
                ChatKind::Slack => "ui.slack",
                ChatKind::MicrosoftTeams => "ui.microsoftTeams",
                ChatKind::Other => "ui.chat",
            };
            words.text(lang, key)
        });
        let support_url = match links {
            Some(links) => links.support_url.clone(),
            None => Some(DOCS_DEFAULT_SUPPORT_URL.to_string()),
        };
        Self {
            chat,
            chat_title,
            is_support_own: support_url
                .as_deref()
                .is_some_and(|url| url != DOCS_DEFAULT_SUPPORT_URL),
            support_url,
            is_github_shown: links.is_none_or(|links| links.is_github_shown),
        }
    }
}

/// What one page shows.
#[derive(Debug)]
struct Body<'a> {
    /// The kind of page the frame is told of: a guide's own name, `model` for a resource,
    /// `data-type` or `404`.
    kind: &'a str,
    /// The view that draws it.
    view: &'static str,
    title: String,
    description: String,
    /// What the view reads.
    data: Value,
}

/// Everything the views read.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PageView<'a> {
    lang: &'a str,
    dir: &'static str,
    page: &'a str,
    view: &'static str,
    page_title: String,
    page_description: String,
    page_data: Value,
    supported_languages: Value,
    current_page: &'a str,
    current_path: String,
    nav_sections: Vec<NavSection>,
    pager: Pager,
    current_location: Option<NavLocation>,
    /// None on the page that says there is no page.
    seo: Option<Seo>,
    /// The docs, in the page's language.
    docs_url: String,
    enable_google_tag_manager: bool,
    tailwind_stylesheet_href: Option<String>,
    #[serde(flatten)]
    top_bar: TopBar,
}

impl ApiReferenceEngine {
    fn guide<'a>(&self, page: &'a str, lang: &str, navigation: &Navigation) -> Option<Body<'a>> {
        let guide = guides_of(self.catalog.is_billing_enabled).find(|guide| guide.slug == page)?;
        let source = GuideSource {
            origin: &self.public_origin,
            catalog: &self.catalog,
            navigation,
        };
        let (title, description) = guide.title_and_description(&self.words, lang);
        Some(Body {
            kind: page,
            view: guide.view,
            title,
            description,
            data: guides::page_data(page, &source),
        })
    }

    fn resource<'a>(&self, resource: &ReferenceResource) -> Option<Body<'a>> {
        let page = ResourcePage::new(&self.catalog, resource, &self.public_origin);
        Some(Body {
            kind: "model",
            view: "resource.html",
            title: resource.name.clone(),
            description: resource.description.clone(),
            data: serde_json::to_value(page).ok()?,
        })
    }

    fn data_type<'a>(&self, data_type: &ReferenceDataType, lang: &str) -> Option<Body<'a>> {
        let page = data_types::page_of(data_type.path)?;
        Some(Body {
            kind: "data-type",
            view: "data_type.html",
            title: data_type.name.to_string(),
            description: page.description.clone(),
            data: data_types::page_data(data_type, page, lang),
        })
    }

    /// The page `page` in `lang` with the frame round it: a resource's, a data type's, a guide's,
    /// or the one that says there is no such page.
    pub(super) fn page_view<'a>(
        &'a self,
        lang: &'a str,
        page: &'a str,
        links: Option<&DocsSiteLinks>,
    ) -> Option<PageView<'a>> {
        let navigation = Navigation::new(&self.catalog, &self.words, lang, page);
        let is_found = page != NOT_FOUND_PAGE;
        let body = if !is_found {
            Body {
                kind: "404",
                view: "not_found.html",
                title: self.words.text(lang, "ui.pageNotFoundMetaTitle"),
                description: self.words.text(lang, "ui.pageNotFoundMetaDescription"),
                data: json!({}),
            }
        } else if let Some(resource) = self.catalog.find_resource(page) {
            self.resource(resource)?
        } else if let Some(data_type) = self.catalog.data_types_by_path.get(page) {
            self.data_type(data_type, lang)?
        } else {
            self.guide(page, lang, &navigation)?
        };
        let languages = SUPPORTED_DOCS_LANGUAGES.iter();
        let languages = languages
            .map(|language| json!({ "code": language.code, "nativeName": language.native_name }));
        Some(PageView {
            lang,
            dir: docs_language_direction(lang),
            page: body.kind,
            view: body.view,
            page_title: body.title,
            page_description: body.description,
            page_data: body.data,
            supported_languages: languages.collect(),
            current_page: page,
            current_path: format!("/reference/{lang}/{page}"),
            pager: navigation.pager(page),
            current_location: navigation.location(page),
            nav_sections: navigation.sections,
            seo: is_found.then(|| Seo::of(&self.public_origin, lang, page)),
            docs_url: if lang == DEFAULT_DOCS_LANGUAGE {
                "/docs".to_string()
            } else {
                format!("/docs/{lang}")
            },
            enable_google_tag_manager: self.google_tag_manager,
            tailwind_stylesheet_href: self
                .tailwind
                .as_ref()
                .map(|sheet| format!("{TAILWIND_PREFIX}{}", sheet.name)),
            top_bar: TopBar::new(&self.words, lang, links),
        })
    }
}
