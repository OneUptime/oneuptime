//! Full `/reference` APIReference engine driven directly by `ou-schema-ir`
//! (zero runtime reflection), supporting all 17 locales, MasterAdmin API hiding
//! when `is_billing_enabled = true`, the 8 pinned featured resources, static
//! guides, DataTypes, Model CRUD pages with generated JSON/`curl`/JS examples,
//! `ReferencePageCache`, sitemap, and raw+gzipped ETag `304` search index
//! (`#13767`).

use crate::docs::{
    docs_language_direction, is_supported_docs_language, pick_docs_language, DEFAULT_DOCS_LANGUAGE,
    SUPPORTED_DOCS_LANGUAGES,
};
use crate::ingress::{
    accepted_encodings, content_type_for_path, gzip_bytes_level5, PrecompressedEncoding,
};
use crate::site_links::{
    read_links, ChatKind, ChatLink, DocsSiteLinks, DocsSiteLinksReader, DOCS_DEFAULT_SUPPORT_URL,
    ONEUPTIME_CHAT_URL,
};
use axum::body::Body;
use axum::extract::{Path as AxumPath, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use bytes::Bytes;
use minijinja::{context, Environment};
use moka::future::Cache as FutureCache;
use ou_cache::record_moka_eviction;
use ou_runtime::app_metrics::cache::{count_cache_lookups, CacheOutcome, CacheTier};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// Cache-Control header emitted for `/reference/search-index/:lang.json`.
mod catalog;
mod render;

pub use catalog::{
    api_resource_category, generate_model_code_examples, is_master_admin_api_table,
    pascal_case_to_dashes, ModelCodeExamples, ReferenceCatalog, ReferenceColumnDoc,
    ReferenceDataType, ReferenceResource, FEATURED_RESOURCE_TABLES, MASTER_ADMIN_API_TABLES,
    MASTER_ADMIN_GUIDE_PAGE, REFERENCE_DATA_TYPES, REFERENCE_SEARCH_INDEX_CACHE_CONTROL,
    REFERENCE_STATIC_CACHE_CONTROL, STATIC_GUIDE_PAGES,
};
use catalog::{
    escape_html_attribute, escape_sitemap_text, is_api_excluded_perms, API_RESOURCE_CATEGORY_ORDER,
};
pub use render::TRANSLATED_REFERENCE_PAGES;
use render::{
    build_resource_detail_context, category_display_label, load_reference_locales,
    render_data_type_body_html, render_guide_body_html, REFERENCE_PAGE_TEMPLATE,
};

/// Entry inside `/reference/search-index/:lang.json` (`APIReference/Utils/RenderContext.ts` + `docs.js:1092`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReferenceSearchEntry {
    /// Entry display name (consumed by `docs.js` cross-site search).
    pub name: String,
    /// URL slug under `/reference/:lang/` (consumed by `docs.js` cross-site search).
    pub slug: String,
    /// Display title alias for backwards-compatible consumers.
    pub title: String,
    /// Section display label (`Guides`, `Featured Resources`, `Resources`, `Data Types`).
    pub section: String,
    /// Stable section identifier (`guides`, `featured`, `resources`, `data-types`).
    pub section_id: String,
    /// Short description for search results.
    pub description: String,
    /// URL slug alias.
    pub path: String,
    /// Localized href (`/reference/:lang/:slug`).
    pub url: String,
    /// REST API endpoint path (`/api/...`, empty string for guides/data types).
    pub api_path: String,
}

/// Top-level payload serialized by `/reference/search-index/:lang.json` matching Node's
/// `RenderContext.getSearchIndexPayloadForLanguage` (`{ lang, entries }`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReferenceSearchIndexResponse {
    /// Locale code for this index.
    pub lang: String,
    /// Searchable reference entries.
    pub entries: Vec<ReferenceSearchEntry>,
}

/// Cached raw + gzipped JSON payload with deterministic SHA-256 hash for ETag generation.
#[derive(Debug, Clone)]
pub struct CachedSearchIndexPayload {
    /// Raw UTF-8 JSON bytes.
    pub body: Bytes,
    /// Gzip-compressed JSON bytes.
    pub gzip: Bytes,
    /// SHA-256 hex digest of `body`.
    pub hash: String,
}

impl CachedSearchIndexPayload {
    /// Returns the exact ETag (`"{hash}"` for raw, `"{hash}-gzip"` for gzip).
    pub fn etag(&self, gzipped: bool) -> String {
        if gzipped {
            format!("\"{}-gzip\"", self.hash)
        } else {
            format!("\"{}\"", self.hash)
        }
    }
}

/// Whether `If-None-Match` names `etag`, as the `fresh` package (Express's `req.fresh`) reads
/// it: "*" as the whole header, or a list split at commas, each item stripped of the spaces
/// (and only spaces) around it, one of which is `etag`, either of them weak. Node reads a
/// header sent more than once as one, joined with ", ".
pub fn if_none_match_matches(headers: &HeaderMap, etag: &str) -> bool {
    let none_match = node_header(headers, header::IF_NONE_MATCH);
    none_match == "*"
        || none_match
            .split(',')
            .map(|item| item.trim_matches(' '))
            .any(|item| {
                item == etag
                    || item.strip_prefix("W/") == Some(etag)
                    || etag.strip_prefix("W/") == Some(item)
            })
}

/// JavaScript's `\s`, which the `fresh` package's Cache-Control pattern reads.
fn is_js_space(c: char) -> bool {
    c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}')
}

/// Express's `req.fresh` for an answer with this ETag and no Last-Modified: the client's copy
/// is current, so a 304 answers it. A request with no If-None-Match nor If-Modified-Since asks
/// for none; `Cache-Control: no-cache` asks for the answer itself; and an If-Modified-Since
/// has no date to be compared with, which `fresh` counts as stale.
pub fn request_is_fresh(headers: &HeaderMap, etag: &str) -> bool {
    let modified_since = headers
        .get(header::IF_MODIFIED_SINCE)
        .is_some_and(|value| !value.is_empty());
    let none_match = node_header(headers, header::IF_NONE_MATCH);
    if !modified_since && none_match.is_empty() {
        return false;
    }
    let no_cache = node_header(headers, header::CACHE_CONTROL)
        .split(',')
        .any(|directive| directive.trim_matches(is_js_space) == "no-cache");
    let etag_fresh = none_match.is_empty() || if_none_match_matches(headers, etag);
    !no_cache && etag_fresh && !modified_since
}

/// Full `/reference` APIReference engine.
pub struct ApiReferenceEngine {
    /// Public origin (`https://oneuptime.com`).
    pub public_origin: String,
    /// Resource & DataType catalog derived from `ou-schema-ir`.
    pub catalog: ReferenceCatalog,
    /// Optional static asset root, served at `/reference/static/*`, `/reference/fonts/*`,
    /// `/reference/assets/*`, and `/reference/favicon.ico`.
    pub static_root: Option<PathBuf>,
    /// Where a page's top bar links come from: the server's Help and Support settings
    /// (`helpLinks`, `DocsSiteLinksStore`), none on a server that serves the reference alone,
    /// whose pages link to what they always did ([`Self::with_site_links`]).
    site_links: Option<Arc<dyn DocsSiteLinksReader>>,
    /// Loaded APIReference locale UI strings keyed by language code (`APIReference/Locales/<lang>.json`).
    locales: HashMap<String, serde_json::Value>,
    /// Cached rendered HTML pages keyed by `(lang, page, links)` (`ReferencePageCache`).
    page_cache: FutureCache<String, String>,
    /// Cached raw + gzipped search index payloads per language.
    search_index_cache: RwLock<HashMap<String, Arc<CachedSearchIndexPayload>>>,
    /// Compiled `minijinja` templates.
    jinja: Environment<'static>,
}

impl fmt::Debug for ApiReferenceEngine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApiReferenceEngine")
            .field("public_origin", &self.public_origin)
            .field("is_billing_enabled", &self.catalog.is_billing_enabled)
            .field("resource_count", &self.catalog.resources.len())
            .finish()
    }
}

impl ApiReferenceEngine {
    /// Creates a new `ApiReferenceEngine` backed by `ou-schema-ir`.
    pub fn new(
        public_origin: impl Into<String>,
        is_billing_enabled: bool,
        static_root: Option<PathBuf>,
    ) -> Self {
        let locales = load_reference_locales(static_root.as_deref());
        let mut jinja = Environment::new();
        let _ = jinja.add_template("reference_page", REFERENCE_PAGE_TEMPLATE);
        Self {
            public_origin: public_origin.into().trim_end_matches('/').to_string(),
            catalog: ReferenceCatalog::from_schema_ir(is_billing_enabled),
            static_root,
            site_links: None,
            locales,
            page_cache: FutureCache::builder()
                .max_capacity(2000)
                .time_to_live(Duration::from_secs(600))
                .eviction_listener(|_k, _v, cause| {
                    record_moka_eviction(CacheTier::MemoryTtl, cause);
                })
                .build(),
            search_index_cache: RwLock::new(HashMap::new()),
            jinja,
        }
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

    fn locale_str<'a>(&'a self, lang: &str, key: &str, fallback: &'a str) -> &'a str {
        let lookup = |code: &str| {
            self.locales
                .get(code)?
                .get("ui")?
                .get(key)?
                .as_str()
                .filter(|s| !s.is_empty())
        };
        lookup(lang)
            .or_else(|| lookup(DEFAULT_DOCS_LANGUAGE))
            .unwrap_or(fallback)
    }

    /// Generates `/reference/sitemap.xml`.
    pub fn generate_sitemap_xml(&self) -> String {
        // Sitemap.ts's sitemap, as buildSitemapXml writes one: every page the navigation lists,
        // at its English address, a line for each element.
        let mut xml = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n",
        );
        for page in self.catalog.navigation_pages() {
            let loc = escape_sitemap_text(&format!(
                "{}/reference/{DEFAULT_DOCS_LANGUAGE}/{page}",
                self.public_origin
            ));
            xml.push_str(&format!("  <url>\n    <loc>{loc}</loc>\n  </url>\n"));
        }
        xml.push_str("</urlset>\n");
        xml
    }

    /// Builds and caches the raw + gzipped `/reference/search-index/:lang.json` payload
    /// matching Node's `RenderContext.getSearchIndexPayloadForLanguage` (`{ lang, entries }`,
    /// where `docs.js:1092` reads `payload.entries` with `name`, `slug`, `apiPath`, `section`).
    pub fn get_search_index_payload(&self, lang: &str) -> Arc<CachedSearchIndexPayload> {
        if let Some(cached) = self.search_index_cache.read().get(lang) {
            return Arc::clone(cached);
        }
        let guides_label = self.locale_str(lang, "guides", "Guides").to_string();
        let featured_label = self
            .locale_str(lang, "featuredResources", "Featured")
            .to_string();
        let resources_label = self.locale_str(lang, "resources", "Resources").to_string();
        let data_types_label = self.locale_str(lang, "dataTypes", "Data Types").to_string();

        let mut entries = Vec::new();
        for &(slug, title) in STATIC_GUIDE_PAGES {
            entries.push(ReferenceSearchEntry {
                name: title.to_string(),
                slug: slug.to_string(),
                title: title.to_string(),
                section: guides_label.clone(),
                section_id: "guides".to_string(),
                description: format!("OneUptime API Reference guide for {title}."),
                path: slug.to_string(),
                url: format!("/reference/{lang}/{slug}"),
                api_path: String::new(),
            });
        }
        if !self.catalog.is_billing_enabled {
            entries.push(ReferenceSearchEntry {
                name: MASTER_ADMIN_GUIDE_PAGE.1.to_string(),
                slug: MASTER_ADMIN_GUIDE_PAGE.0.to_string(),
                title: MASTER_ADMIN_GUIDE_PAGE.1.to_string(),
                section: guides_label,
                section_id: "guides".to_string(),
                description: "Self-hosted Master Admin API authentication and endpoints."
                    .to_string(),
                path: MASTER_ADMIN_GUIDE_PAGE.0.to_string(),
                url: format!("/reference/{lang}/{}", MASTER_ADMIN_GUIDE_PAGE.0),
                api_path: String::new(),
            });
        }
        for dt in REFERENCE_DATA_TYPES {
            entries.push(ReferenceSearchEntry {
                name: dt.name.to_string(),
                slug: dt.path.to_string(),
                title: dt.name.to_string(),
                section: data_types_label.clone(),
                section_id: "data-types".to_string(),
                description: dt.description.to_string(),
                path: dt.path.to_string(),
                url: format!("/reference/{lang}/{}", dt.path),
                api_path: String::new(),
            });
        }
        for res in &self.catalog.resources {
            let desc = ou_schema_ir::find_pg_table(&res.table_name)
                .and_then(|t| t.table_description)
                .filter(|d| !d.is_empty())
                .map_or_else(
                    || format!("API endpoints for {}", res.name),
                    ToString::to_string,
                );
            entries.push(ReferenceSearchEntry {
                name: res.name.clone(),
                slug: res.path.clone(),
                title: res.name.clone(),
                section: if res.is_featured {
                    featured_label.clone()
                } else {
                    resources_label.clone()
                },
                section_id: if res.is_featured {
                    "featured".to_string()
                } else {
                    "resources".to_string()
                },
                description: desc,
                path: res.path.clone(),
                url: format!("/reference/{lang}/{}", res.path),
                api_path: format!("/api{}", res.crud_api_path),
            });
        }
        let envelope = ReferenceSearchIndexResponse {
            lang: lang.to_string(),
            entries,
        };
        let body_vec = serde_json::to_vec(&envelope).unwrap_or_default();
        let gzip_vec = gzip_bytes_level5(&body_vec).unwrap_or_default();
        let mut hasher = Sha256::new();
        hasher.update(&body_vec);
        let hash = hex::encode(hasher.finalize());
        let payload = Arc::new(CachedSearchIndexPayload {
            body: Bytes::from(body_vec),
            gzip: Bytes::from(gzip_vec),
            hash,
        });
        self.search_index_cache
            .write()
            .insert(lang.to_string(), Arc::clone(&payload));
        payload
    }

    /// Renders a styled `/reference/:lang/:page` HTML document via `minijinja` with full sidebar
    /// navigation, model fields, permissions, endpoints, guides, and data type documentation.
    ///
    /// Its top bar's chat, Support and GitHub (`links`) follow the server's Help and Support
    /// settings (`views/partials/nav.ejs`): OneUptime's community Slack, the server's own chat
    /// for a signed-in reader, or none; the server's help page, or none; GitHub none once it is
    /// hidden. Without the settings the bar links to what it always did.
    pub async fn render_page_html(
        &self,
        lang: &str,
        page: &str,
        links: Option<&DocsSiteLinks>,
    ) -> Option<String> {
        if !self.catalog.is_valid_page(page) {
            return None;
        }
        let cache_key = format!("{lang}|{page}|{}", DocsSiteLinks::cache_key(links));
        if let Some(cached) = self.page_cache.get(&cache_key).await {
            count_cache_lookups(CacheTier::MemoryTtl, CacheOutcome::Hit, 1);
            return Some(cached);
        }
        count_cache_lookups(CacheTier::MemoryTtl, CacheOutcome::Miss, 1);

        let dir = docs_language_direction(lang);
        let mut is_data_type_page = false;
        let mut resource_detail: Option<serde_json::Value> = None;
        let mut body_html = String::new();
        let (title, description, examples) =
            if let Some(&(_, guide_title)) = STATIC_GUIDE_PAGES.iter().find(|&&(s, _)| s == page) {
                body_html = render_guide_body_html(page, lang, &self.public_origin, &self.catalog);
                (
                    guide_title.to_string(),
                    format!("OneUptime API Reference guide for {guide_title}."),
                    None,
                )
            } else if !self.catalog.is_billing_enabled && page == MASTER_ADMIN_GUIDE_PAGE.0 {
                body_html = render_guide_body_html(page, lang, &self.public_origin, &self.catalog);
                (
                    MASTER_ADMIN_GUIDE_PAGE.1.to_string(),
                    "Self-hosted Master Admin API authentication and endpoints.".to_string(),
                    None,
                )
            } else if let Some(dt) = self.catalog.data_types_by_path.get(page) {
                is_data_type_page = true;
                body_html = render_data_type_body_html(dt);
                (dt.name.to_string(), dt.description.to_string(), None)
            } else {
                let res = self.catalog.find_resource(page)?;
                let kind = if res.is_analytics {
                    "ClickHouse Analytics"
                } else {
                    "Database"
                };
                let desc = format!(
                    "{kind} resource `{}` served at `/api{}`.",
                    res.table_name, res.crud_api_path
                );
                let ex = generate_model_code_examples(res, &self.public_origin);
                let detail = build_resource_detail_context(res);
                if !detail.is_null() {
                    resource_detail = Some(detail);
                }
                (res.name.clone(), desc, Some(ex))
            };

        let translated = TRANSLATED_REFERENCE_PAGES.contains(&page);
        let canonical_lang = if translated && is_supported_docs_language(lang) {
            lang
        } else {
            DEFAULT_DOCS_LANGUAGE
        };
        let canonical_url = format!("{}/reference/{canonical_lang}/{page}", self.public_origin);
        let x_default_url = format!(
            "{}/reference/{DEFAULT_DOCS_LANGUAGE}/{page}",
            self.public_origin
        );
        let hreflang_alternates: Vec<BTreeMap<&str, String>> = SUPPORTED_DOCS_LANGUAGES
            .iter()
            .filter(|_| translated)
            .map(|l| {
                BTreeMap::from([
                    ("code", l.code.to_string()),
                    (
                        "href",
                        format!("{}/reference/{}/{page}", self.public_origin, l.code),
                    ),
                ])
            })
            .collect();
        let featured: Vec<serde_json::Value> = self
            .catalog
            .featured_resources()
            .into_iter()
            .map(|r| serde_json::json!({ "name": r.name, "path": r.path }))
            .collect();

        let mut nav_guides: Vec<serde_json::Value> = STATIC_GUIDE_PAGES
            .iter()
            .map(|&(slug, gtitle)| serde_json::json!({ "path": slug, "title": gtitle }))
            .collect();
        if !self.catalog.is_billing_enabled {
            nav_guides.push(serde_json::json!({
                "path": MASTER_ADMIN_GUIDE_PAGE.0,
                "title": MASTER_ADMIN_GUIDE_PAGE.1
            }));
        }
        let nav_resource_categories: Vec<serde_json::Value> = API_RESOURCE_CATEGORY_ORDER
            .iter()
            .filter_map(|cat| {
                let items: Vec<serde_json::Value> = self
                    .catalog
                    .resources
                    .iter()
                    .filter(|r| api_resource_category(&r.table_name) == *cat)
                    .map(|r| serde_json::json!({ "name": r.name, "path": r.path }))
                    .collect();
                if items.is_empty() {
                    return None;
                }
                let is_open = items
                    .iter()
                    .any(|it| it.get("path").and_then(|v| v.as_str()) == Some(page));
                Some(serde_json::json!({
                    "id": cat,
                    "label": category_display_label(cat),
                    "is_open": is_open,
                    "items": items
                }))
            })
            .collect();
        let nav_data_types: Vec<serde_json::Value> = REFERENCE_DATA_TYPES
            .iter()
            .map(|dt| serde_json::json!({ "name": dt.name, "path": dt.path }))
            .collect();

        let meta_description = escape_html_attribute(&description);
        // `nav.ejs`'s `referenceChat`, `referenceSupportUrl` and `isReferenceGitHubShown`.
        let chat = match links {
            Some(links) => links.chat.clone(),
            None => Some(ChatLink {
                url: ONEUPTIME_CHAT_URL.to_string(),
                kind: ChatKind::Slack,
                is_one_uptime: true,
            }),
        };
        let chat_title = chat.as_ref().map(|chat| match chat.kind {
            ChatKind::Slack => self.locale_str(lang, "slack", "Slack"),
            ChatKind::MicrosoftTeams => self.locale_str(lang, "microsoftTeams", "Microsoft Teams"),
            ChatKind::Other => self.locale_str(lang, "chat", "Chat"),
        });
        let support_url = match links {
            Some(links) => links.support_url.clone(),
            None => Some(DOCS_DEFAULT_SUPPORT_URL.to_string()),
        };
        let is_support_own = support_url
            .as_deref()
            .is_some_and(|url| url != DOCS_DEFAULT_SUPPORT_URL);
        let is_github_shown = links.is_none_or(|links| links.is_github_shown);
        let page_context = context! {
            lang => lang,
            dir => dir,
            page => page,
            title => title,
            description => description,
            meta_description => meta_description,
            canonical_url => canonical_url,
            x_default_url => x_default_url,
            hreflang_alternates => hreflang_alternates,
            featured => featured,
            nav_guides => nav_guides,
            nav_resource_categories => nav_resource_categories,
            nav_data_types => nav_data_types,
            is_data_type_page => is_data_type_page,
            supported_languages => SUPPORTED_DOCS_LANGUAGES,
            resource_detail => resource_detail,
            examples => examples,
            body_html => body_html,
            is_billing_enabled => self.catalog.is_billing_enabled,
            ui_meta_title_suffix => self.locale_str(lang, "metaTitleSuffix", "OneUptime API Reference"),
            ui_guides => self.locale_str(lang, "guides", "Guides"),
            ui_featured => self.locale_str(lang, "featuredResources", "Featured Resources"),
            ui_data_types => self.locale_str(lang, "dataTypes", "Data Types"),
            ui_search_placeholder => self.locale_str(lang, "searchPlaceholder", "Search the API reference..."),
            ui_switch_language => self.locale_str(lang, "switchLanguage", "Switch language"),
            ui_site_links => self.locale_str(lang, "siteLinksAria", "Site links"),
            ui_home => self.locale_str(lang, "home", "Home"),
            ui_support => self.locale_str(lang, "support", "Support"),
            ui_github => self.locale_str(lang, "github", "GitHub"),
            chat => chat,
            chat_title => chat_title,
            support_url => support_url,
            is_support_own => is_support_own,
            is_github_shown => is_github_shown,
        };
        let template = self.jinja.get_template("reference_page").ok()?;
        let rendered = template.render(page_context).ok()?;

        self.page_cache.insert(cache_key, rendered.clone()).await;
        Some(rendered)
    }

    /// Builds the complete `/reference` Axum router, including `/reference/fonts/*`,
    /// `/reference/assets/*`, and `/reference/favicon.ico` alongside `/reference/static/*`.
    pub fn into_router(self: Arc<Self>) -> Router {
        Router::new()
            .route("/reference", get(reference_root_redirect))
            .route("/reference/sitemap.xml", get(reference_sitemap))
            .route("/reference/favicon.ico", get(reference_favicon_asset))
            .route("/reference/fonts/{*path}", get(reference_fonts_asset))
            .route("/reference/assets/{*path}", get(reference_assets_asset))
            .route(
                "/reference/search-index/{lang_file}",
                get(reference_search_index),
            )
            .route("/reference/static/{*path}", get(reference_static_asset))
            .route("/reference/page-not-found", get(reference_legacy_not_found))
            .route("/reference/{seg}", get(reference_single_segment))
            .route("/reference/{lang}/{page}", get(reference_lang_page))
            .route(
                "/reference/{lang}/{page}/{*rest}",
                get(reference_fallback_not_found),
            )
            .with_state(self)
    }
}

/// A redirect to `location`: a language and a page the reference has, with the request's own
/// query at most, which is always a header value.
fn redirect(status: StatusCode, location: &str) -> Response {
    let headers: HeaderMap = HeaderValue::from_str(location)
        .into_iter()
        .map(|value| (header::LOCATION, value))
        .collect();
    (status, headers).into_response()
}

/// A header value as Node reads it: each byte a character (latin1).
fn latin1(value: &HeaderValue) -> String {
    value.as_bytes().iter().copied().map(char::from).collect()
}

/// A request header as Node reads `req.headers[name]`: a header sent more than once is one
/// value, its values joined with ", "; one not sent is "".
fn node_header(headers: &HeaderMap, name: header::HeaderName) -> String {
    headers
        .get_all(name)
        .iter()
        .map(latin1)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Index.ts's pickLanguage for an address that names no language: the first language of
/// Accept-Language whose primary subtag the reference has, whatever its weight; else English.
fn pick_language(headers: &HeaderMap) -> &'static str {
    pick_docs_language(None, Some(&node_header(headers, header::ACCEPT_LANGUAGE)))
}

fn with_query(target: &str, uri: &Uri) -> String {
    match uri.query() {
        Some(q) if !q.is_empty() => format!("{target}?{q}"),
        _ => target.to_string(),
    }
}

fn reference_not_found_html(lang: &str) -> Response {
    let dir = docs_language_direction(lang);
    let html = format!(
        r#"<!DOCTYPE html><html lang="{lang}" dir="{dir}"><head><meta charset="utf-8"><title>Page not found | OneUptime API Reference</title></head><body><h1>404 - Page not found</h1></body></html>"#
    );
    (
        StatusCode::NOT_FOUND,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        html,
    )
        .into_response()
}

async fn reference_root_redirect(headers: HeaderMap) -> Response {
    let lang = pick_language(&headers);
    let mut response = redirect(
        StatusCode::FOUND,
        &format!("/reference/{lang}/introduction"),
    );
    response
        .headers_mut()
        .insert(header::VARY, HeaderValue::from_static("Accept-Language"));
    response
}

async fn reference_sitemap(State(engine): State<Arc<ApiReferenceEngine>>) -> Response {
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

async fn reference_search_index(
    State(engine): State<Arc<ApiReferenceEngine>>,
    AxumPath(lang_file): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    // Express's `:lang.json` takes a name of one character or more; any other name is the
    // reference's catch-all, its 404 page.
    let Some(lang) = lang_file
        .strip_suffix(".json")
        .filter(|lang| !lang.is_empty())
    else {
        return reference_not_found_html(DEFAULT_DOCS_LANGUAGE);
    };
    if !is_supported_docs_language(lang) {
        return (
            StatusCode::NOT_FOUND,
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            r#"{"error":"Unsupported language"}"#,
        )
            .into_response();
    }

    let payload = engine.get_search_index_payload(lang);
    let accepts_gzip = accepted_encodings(
        headers
            .get(header::ACCEPT_ENCODING)
            .and_then(|v| v.to_str().ok()),
    )
    .contains(&PrecompressedEncoding::Gzip);

    let etag = payload.etag(accepts_gzip);
    let mut resp_headers = HeaderMap::new();
    resp_headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    // A hex digest, with a suffix of its own: always a header value.
    resp_headers.extend(
        HeaderValue::from_str(&etag)
            .ok()
            .map(|value| (header::ETAG, value)),
    );
    resp_headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(REFERENCE_SEARCH_INDEX_CACHE_CONTROL),
    );

    if request_is_fresh(&headers, &etag) {
        return (StatusCode::NOT_MODIFIED, resp_headers).into_response();
    }

    resp_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    if accepts_gzip {
        resp_headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        (
            StatusCode::OK,
            resp_headers,
            Body::from(payload.gzip.clone()),
        )
            .into_response()
    } else {
        (
            StatusCode::OK,
            resp_headers,
            Body::from(payload.body.clone()),
        )
            .into_response()
    }
}

fn serve_reference_static_rel(engine: &ApiReferenceEngine, rel: &str) -> Response {
    let Some(ref root) = engine.static_root else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if rel.contains('\0') || rel.split(['/', '\\']).any(|s| s.starts_with('.')) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let full = root.join(rel);
    if !full.starts_with(root) {
        return StatusCode::NOT_FOUND.into_response();
    }
    match std::fs::read(&full) {
        Ok(data) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, content_type_for_path(&full)),
                (header::CACHE_CONTROL, REFERENCE_STATIC_CACHE_CONTROL),
            ],
            data,
        )
            .into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn reference_static_asset(
    State(engine): State<Arc<ApiReferenceEngine>>,
    AxumPath(rel): AxumPath<String>,
) -> Response {
    serve_reference_static_rel(&engine, &rel)
}

async fn reference_favicon_asset(State(engine): State<Arc<ApiReferenceEngine>>) -> Response {
    serve_reference_static_rel(&engine, "favicon.ico")
}

async fn reference_fonts_asset(
    State(engine): State<Arc<ApiReferenceEngine>>,
    AxumPath(rel): AxumPath<String>,
) -> Response {
    serve_reference_static_rel(&engine, &format!("fonts/{rel}"))
}

async fn reference_assets_asset(
    State(engine): State<Arc<ApiReferenceEngine>>,
    AxumPath(rel): AxumPath<String>,
) -> Response {
    serve_reference_static_rel(&engine, &format!("assets/{rel}"))
}

async fn reference_legacy_not_found(headers: HeaderMap) -> Response {
    let lang = pick_language(&headers);
    redirect(
        StatusCode::FOUND,
        &format!("/reference/{lang}/page-not-found"),
    )
}

async fn reference_single_segment(
    State(engine): State<Arc<ApiReferenceEngine>>,
    AxumPath(seg): AxumPath<String>,
    uri: Uri,
) -> Response {
    if is_supported_docs_language(&seg) {
        let target = with_query(&format!("/reference/{seg}/introduction"), &uri);
        return redirect(StatusCode::MOVED_PERMANENTLY, &target);
    }
    if engine.catalog.is_valid_page(&seg) {
        let target = with_query(&format!("/reference/{DEFAULT_DOCS_LANGUAGE}/{seg}"), &uri);
        return redirect(StatusCode::MOVED_PERMANENTLY, &target);
    }
    reference_not_found_html(DEFAULT_DOCS_LANGUAGE)
}

async fn reference_lang_page(
    State(engine): State<Arc<ApiReferenceEngine>>,
    headers: HeaderMap,
    AxumPath((lang, page)): AxumPath<(String, String)>,
) -> Response {
    if !is_supported_docs_language(&lang) {
        return reference_not_found_html(DEFAULT_DOCS_LANGUAGE);
    }
    if page == "page-not-found" {
        return reference_not_found_html(&lang);
    }
    let links = engine.site_links(&headers).await;
    match engine.render_page_html(&lang, &page, links.as_ref()).await {
        Some(html) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            html,
        )
            .into_response(),
        None => reference_not_found_html(&lang),
    }
}

async fn reference_fallback_not_found() -> Response {
    reference_not_found_html(DEFAULT_DOCS_LANGUAGE)
}

#[cfg(test)]
mod tests {
    use super::escape_html_attribute;

    #[test]
    fn escape_html_attribute_escapes_all_attribute_special_chars() {
        assert_eq!(
            escape_html_attribute(r#"A & B <tag> "quoted" 'single'"#),
            "A &amp; B &lt;tag&gt; &quot;quoted&quot; &#39;single&#39;"
        );
        assert_eq!(
            escape_html_attribute("Database resource `Monitor` served at `/api/monitor`."),
            "Database resource `Monitor` served at `/api/monitor`."
        );
    }
}
