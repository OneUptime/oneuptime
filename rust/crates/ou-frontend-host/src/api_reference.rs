//! The API reference (`/reference`): the guides, a page for each resource and each data type of
//! the API, in 17 languages, its search index and its sitemap. What it says of the resources is
//! read from the schema (`ou-schema-ir`), and what the pages link to from the server's Help and
//! Support settings (#13767).

use crate::docs::views::DocsTailwindStylesheet;
use crate::docs::{is_supported_docs_language, pick_docs_language, DEFAULT_DOCS_LANGUAGE};
use crate::ingress::serve_static_file_with_headers;
use crate::site_links::{read_links, DocsSiteLinks, DocsSiteLinksReader};
use axum::extract::{Path as AxumPath, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use minijinja::Environment;
use moka::future::Cache as FutureCache;
use ou_cache::record_moka_eviction;
use ou_runtime::app_metrics::cache::{count_cache_lookups, CacheOutcome, CacheTier};
use parking_lot::RwLock;
use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

mod catalog;
mod data_types;
mod guides;
mod kept;
mod navigation;
mod page;
mod render;
mod request_examples;
mod views;
mod words;

use catalog::escape_sitemap_text;
pub use catalog::{
    api_resource_category, generate_model_code_examples, is_master_admin_api_table,
    pascal_case_to_dashes, ModelCodeExamples, ReferenceCatalog, ReferenceColumnDoc,
    ReferenceDataType, ReferenceResource, FEATURED_RESOURCE_TABLES, MASTER_ADMIN_API_TABLES,
    REFERENCE_DATA_TYPES, REFERENCE_SEARCH_INDEX_CACHE_CONTROL, REFERENCE_STATIC_CACHE_CONTROL,
};
use kept::{Kept, KEPT_PAGES_BYTES};
use navigation::Navigation;
use render::REFERENCE_PAGE_TEMPLATE;
use views::ReferenceViews;
use words::ReferenceWords;

/// The reference pages written in every language (Seo.ts's
/// `TRANSLATED_REFERENCE_PAGES`): each is its own canonical page in each
/// language. Any other page - a resource's, a data type's - names its English
/// page canonical, and lists no alternates.
pub const TRANSLATED_REFERENCE_PAGES: [&str; 7] = [
    "introduction",
    "authentication",
    "pagination",
    "errors",
    "openapi",
    "data-types",
    "master-admin-apis",
];

/// The page that says there is no such page.
const NOT_FOUND_PAGE: &str = "page-not-found";

/// Where the pages link the reference's own stylesheet.
const TAILWIND_PREFIX: &str = "/reference/tailwind/";

/// Whether `If-None-Match` names `etag` (shared via `ou_http_kit::content_negotiation`).
pub use ou_http_kit::content_negotiation::if_none_match_matches;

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
        .any(|directive| directive.trim_matches(ou_config::js::is_whitespace) == "no-cache");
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
    /// Whether the pages have the hosted site's tag manager, for who agrees to it.
    pub google_tag_manager: bool,
    /// Where a page's top bar links come from: the server's Help and Support settings
    /// (`helpLinks`, `DocsSiteLinksStore`), none on a server that serves the reference alone,
    /// whose pages link to what they always did ([`Self::with_site_links`]).
    site_links: Option<Arc<dyn DocsSiteLinksReader>>,
    words: Arc<ReferenceWords>,
    views: ReferenceViews,
    /// The stylesheet built with the image: none where none was, and the pages then make their
    /// own in the browser.
    tailwind: Option<DocsTailwindStylesheet>,
    /// The pages as they were drawn, by language, name and links.
    page_cache: FutureCache<String, Arc<Kept>>,
    /// Each language's search index.
    search_index_cache: RwLock<HashMap<String, Arc<Kept>>>,
    /// The template of the resources' pages.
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
    /// The reference of the server at `public_origin`. Its words are beside `static_root`
    /// (`Locales`).
    pub fn new(
        public_origin: impl Into<String>,
        is_billing_enabled: bool,
        static_root: Option<PathBuf>,
    ) -> Self {
        let words = static_root
            .as_deref()
            .and_then(Path::parent)
            .map(|reference| ReferenceWords::load(&reference.join("Locales")));
        let words = Arc::new(words.unwrap_or_default());
        let mut jinja = Environment::new();
        let _ = jinja.add_template("reference_page", REFERENCE_PAGE_TEMPLATE);
        Self {
            public_origin: public_origin.into().trim_end_matches('/').to_string(),
            catalog: ReferenceCatalog::from_schema_ir(is_billing_enabled),
            static_root,
            google_tag_manager: false,
            site_links: None,
            views: ReferenceViews::new(Arc::clone(&words)),
            words,
            tailwind: None,
            page_cache: FutureCache::builder()
                .max_capacity(KEPT_PAGES_BYTES)
                .weigher(|key: &String, page: &Arc<Kept>| {
                    page.size()
                        .saturating_add(u32::try_from(key.len()).unwrap_or(u32::MAX))
                })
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

    /// The same engine, its pages with the stylesheet the build wrote in `directory`.
    pub fn with_tailwind_directory(mut self, directory: &Path) -> Self {
        self.tailwind = DocsTailwindStylesheet::find(directory);
        self
    }

    /// What a page asked for with `headers` links to (`DocsSiteLinksStore.getLinks`): none
    /// without the server's settings, and the page links to what it always did.
    pub async fn site_links(&self, headers: &HeaderMap) -> Option<DocsSiteLinks> {
        read_links(self.site_links.as_ref(), headers).await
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

    /// What the search of the reference and of the docs reads in `lang`: every page the
    /// navigation lists.
    pub fn get_search_index_payload(&self, lang: &str) -> Arc<Kept> {
        if let Some(cached) = self.search_index_cache.read().get(lang) {
            return Arc::clone(cached);
        }
        let navigation = Navigation::new(&self.catalog, &self.words, lang, "");
        let index = serde_json::to_vec(&navigation.search_index(lang));
        let kept = Arc::new(Kept::search_index(&index.unwrap_or_default()));
        self.search_index_cache
            .write()
            .insert(lang.to_string(), Arc::clone(&kept));
        kept
    }

    /// The page `page` in `lang`, none for a page the reference does not have.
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
        String::from_utf8(self.page(lang, page, links).await?.body()).ok()
    }

    /// The page `page` in `lang`, drawn once for all who ask for it together or later.
    async fn page(
        &self,
        lang: &str,
        page: &str,
        links: Option<&DocsSiteLinks>,
    ) -> Option<Arc<Kept>> {
        if page != NOT_FOUND_PAGE && !self.catalog.is_valid_page(page) {
            return None;
        }
        let key = format!("{lang}|{page}|{}", DocsSiteLinks::cache_key(links));
        let drawn = async {
            let html = match self.catalog.find_resource(page) {
                Some(resource) => self.draw_resource(lang, resource, links),
                None => self.views.draw(&self.page_view(lang, page, links)?),
            };
            let html = html.inspect_err(|error| {
                tracing::error!(%error, page, lang, "a page of the API reference could not be drawn");
            });
            Some(Arc::new(Kept::page(&html.ok()?, links)))
        };
        let entry = self
            .page_cache
            .entry(key)
            .or_optionally_insert_with(drawn)
            .await?;
        let outcome = if entry.is_fresh() {
            CacheOutcome::Miss
        } else {
            CacheOutcome::Hit
        };
        count_cache_lookups(CacheTier::MemoryTtl, outcome, 1);
        Some(entry.into_value())
    }

    /// Answers a request for `page` in `lang`, a page the reference does not have with the one
    /// that says so.
    async fn answer_page(&self, lang: &str, page: &str, headers: &HeaderMap) -> Response {
        let links = self.site_links(headers).await;
        if page != NOT_FOUND_PAGE {
            if let Some(kept) = self.page(lang, page, links.as_ref()).await {
                return kept.answer(StatusCode::OK, headers);
            }
        }
        match self.page(lang, NOT_FOUND_PAGE, links.as_ref()).await {
            Some(kept) => kept.answer(StatusCode::NOT_FOUND, headers),
            None => StatusCode::NOT_FOUND.into_response(),
        }
    }

    /// Answers a request for an address that is no page of any language.
    async fn not_found(&self, headers: &HeaderMap) -> Response {
        self.answer_page(DEFAULT_DOCS_LANGUAGE, NOT_FOUND_PAGE, headers)
            .await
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
            .route(
                "/reference/tailwind/{name}",
                get(reference_tailwind_stylesheet),
            )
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
        return engine.not_found(&headers).await;
    };
    if !is_supported_docs_language(lang) {
        return (
            StatusCode::NOT_FOUND,
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            r#"{"error":"Unsupported language"}"#,
        )
            .into_response();
    }

    engine
        .get_search_index_payload(lang)
        .answer(StatusCode::OK, &headers)
}

fn serve_reference_static_rel(
    engine: &ApiReferenceEngine,
    rel: &str,
    headers: &HeaderMap,
) -> Response {
    let Some(ref root) = engine.static_root else {
        return StatusCode::NOT_FOUND.into_response();
    };
    serve_static_file_with_headers(root, rel, headers, REFERENCE_STATIC_CACHE_CONTROL, None)
        .unwrap_or_else(|| StatusCode::NOT_FOUND.into_response())
}

async fn reference_static_asset(
    State(engine): State<Arc<ApiReferenceEngine>>,
    AxumPath(rel): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    serve_reference_static_rel(&engine, &rel, &headers)
}

async fn reference_favicon_asset(
    State(engine): State<Arc<ApiReferenceEngine>>,
    headers: HeaderMap,
) -> Response {
    serve_reference_static_rel(&engine, "favicon.ico", &headers)
}

async fn reference_fonts_asset(
    State(engine): State<Arc<ApiReferenceEngine>>,
    AxumPath(rel): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    serve_reference_static_rel(&engine, &format!("fonts/{rel}"), &headers)
}

async fn reference_assets_asset(
    State(engine): State<Arc<ApiReferenceEngine>>,
    AxumPath(rel): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    serve_reference_static_rel(&engine, &format!("assets/{rel}"), &headers)
}

/// `/reference/tailwind/{name}`: the stylesheet the pages link. A name that is not a stylesheet's
/// is a page the reference does not have.
async fn reference_tailwind_stylesheet(
    State(engine): State<Arc<ApiReferenceEngine>>,
    AxumPath(name): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let sheet = engine.tailwind.as_ref();
    match sheet.and_then(|sheet| sheet.answer(&name, &headers)) {
        Some(answer) => answer,
        None => engine.not_found(&headers).await,
    }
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
    headers: HeaderMap,
) -> Response {
    if is_supported_docs_language(&seg) {
        let target = with_query(&format!("/reference/{seg}/introduction"), &uri);
        return redirect(StatusCode::MOVED_PERMANENTLY, &target);
    }
    if engine.catalog.is_valid_page(&seg) {
        let target = with_query(&format!("/reference/{DEFAULT_DOCS_LANGUAGE}/{seg}"), &uri);
        return redirect(StatusCode::MOVED_PERMANENTLY, &target);
    }
    engine.not_found(&headers).await
}

async fn reference_lang_page(
    State(engine): State<Arc<ApiReferenceEngine>>,
    headers: HeaderMap,
    AxumPath((lang, page)): AxumPath<(String, String)>,
) -> Response {
    if is_supported_docs_language(&lang) {
        engine.answer_page(&lang, &page, &headers).await
    } else {
        engine.not_found(&headers).await
    }
}

/// An address below a page's: no page, said in the address's language.
async fn reference_fallback_not_found(
    State(engine): State<Arc<ApiReferenceEngine>>,
    headers: HeaderMap,
    AxumPath((lang, _, _)): AxumPath<(String, String, String)>,
) -> Response {
    if is_supported_docs_language(&lang) {
        engine.answer_page(&lang, NOT_FOUND_PAGE, &headers).await
    } else {
        engine.not_found(&headers).await
    }
}

#[cfg(test)]
mod tests;
