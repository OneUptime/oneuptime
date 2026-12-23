//! Status pages', public dashboards' and forms' own pages, as Node's
//! Frontend feature set renders them (`packages/App/FeatureSet/Frontend/Index.ts`):
//! under `/status-page` and `/public-dashboard`, and on the hosts of their
//! own (`registerCustomDomainFallback`), each with what the page's data
//! names, read through a [`FrontendDomainResolver`] (on PostgreSQL,
//! `ou_frontend_host::pg_resolver::PgFrontendResolver`).
//!
//! [`FrontendDomainResolver`]: ou_frontend_host::spa::FrontendDomainResolver

use std::net::IpAddr;

use axum::body::Body;
use axum::http::header::{
    CACHE_CONTROL, CONTENT_TYPE, HOST, LOCATION, X_CONTENT_TYPE_OPTIONS, X_FRAME_OPTIONS,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::Response;
use ou_auth::account_links::js_trim;
use ou_domain_platform::status_pages_forms::encode_url;
use ou_frontend_host::public_pages::{
    normalize_request_host, request_hostname, status_page_loads_tailwind_runtime,
    DEFAULT_PUBLIC_DASHBOARD_DESCRIPTION, DEFAULT_PUBLIC_DASHBOARD_TITLE,
    DEFAULT_STATUS_PAGE_DESCRIPTION, DEFAULT_STATUS_PAGE_FAVICON_URL, DEFAULT_STATUS_PAGE_LANGUAGE,
    DEFAULT_STATUS_PAGE_TITLE,
};
use ou_frontend_host::spa::{
    is_route_reserved_against_spa_fallback, should_skip_status_page_domain_fallback_route,
    CustomDomainKind, PublicDashboardDocumentMeta, StatusPageDocumentMeta,
};
use ou_security::http_guards::StatusPageContentSecurityPolicy;

use super::page::{write_escaped, PageVariant, Slot, ThemeHead};
use super::{Frontend, FrontendHost, Site, NOINDEX_ROBOTS_DIRECTIVE};

/// Whether Node answers `path` with a status page's or public dashboard's
/// feed or `llms.txt`, ahead of the pages (Frontend/Index.ts's `init`):
/// `/rss`, `/maintenance.ics` and `/llms.txt`, and under a page's preview
/// link. Those are not served here yet; the pages never answer them.
pub fn is_feed_path(path: &str) -> bool {
    let under = |prefix: &str, files: &[&str]| {
        path.strip_prefix(prefix).is_some_and(|rest| {
            files.iter().any(|file| {
                rest.strip_suffix(file)
                    .is_some_and(|id| !id.is_empty() && !id.contains('/'))
            })
        })
    };
    matches!(path, "/rss" | "/maintenance.ics" | "/llms.txt")
        || under(
            STATUS_PAGE_PREVIEW_SEGMENT,
            &["/rss", "/maintenance.ics", "/llms.txt"],
        )
        || under(PUBLIC_DASHBOARD_PREVIEW_SEGMENT, &["/llms.txt"])
}

/// What names a status page in a path (`isStatusPagePreviewPath`): a preview link.
pub const STATUS_PAGE_PREVIEW_SEGMENT: &str = "/status-page/";

/// What names a public dashboard in a path, as `getPublicDashboardData` reads it.
pub const PUBLIC_DASHBOARD_PREVIEW_SEGMENT: &str = "/public-dashboard/";

/// The page a path names, as Node's page data finds it: what follows the
/// first `segment` up to the next `/`; `None` for a path without `segment`,
/// whose page is the one at the request's host.
pub fn named_in_path<'a>(path: &'a str, segment: &str) -> Option<&'a str> {
    path.split_once(segment)
        .map(|(_, rest)| rest.split('/').next().unwrap_or_default())
}

/// A status page's RSS feed, for its HTML's autodiscovery link: under the
/// page's preview link, else the host's own `/rss`.
pub fn status_page_rss_feed_path(preview: Option<&str>) -> String {
    match preview {
        Some(id) if !id.is_empty() => format!("/status-page/{id}/rss"),
        _ => "/rss".to_string(),
    }
}

/// What Node renders a status page's HTML with (`StatusPageFrontendConfig`'s
/// `getVariablesToRenderIndexPage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusPageHead {
    /// `title`.
    pub title: String,
    /// `description`.
    pub description: String,
    /// `faviconUrl`.
    pub favicon_url: String,
    /// `lang`.
    pub lang: String,
    /// `dir`: `rtl`, or `ltr`.
    pub dir: String,
    /// `rssFeedPath`.
    pub rss_feed_path: String,
    /// `statusPageTheme`.
    pub theme: ThemeHead,
    /// `statusPageStyle`.
    pub style: String,
    /// Whether search engines may keep the page (`isSearchEngineIndexingEnabled`):
    /// where not, it carries the robots tag and header.
    pub indexable: bool,
    /// What the page tells its app of the page at its address
    /// (`statusPageBootstrapJson`).
    pub bootstrap: Option<String>,
}

impl StatusPageHead {
    /// A page's own: its bootstrap only on a host of its own, never on a
    /// preview link.
    pub fn of(meta: StatusPageDocumentMeta, rss_feed_path: String, is_preview: bool) -> Self {
        Self {
            title: meta.title,
            description: meta.description,
            favicon_url: meta.favicon_url,
            lang: meta.lang,
            dir: meta.dir,
            rss_feed_path,
            theme: ThemeHead::of(&meta.theme),
            style: meta.visual_theme,
            indexable: meta.allow_search_engine_indexing,
            bootstrap: meta
                .bootstrap
                .filter(|_| !is_preview)
                .map(|bootstrap| bootstrap.script_json()),
        }
    }

    /// Node's when it has no page's data to render: no page is named, none
    /// answers, or it could not be read. The light page every status page
    /// starts from, in English.
    pub fn fallback(rss_feed_path: String, indexable: bool) -> Self {
        Self {
            title: DEFAULT_STATUS_PAGE_TITLE.to_string(),
            description: DEFAULT_STATUS_PAGE_DESCRIPTION.to_string(),
            favicon_url: DEFAULT_STATUS_PAGE_FAVICON_URL.to_string(),
            lang: DEFAULT_STATUS_PAGE_LANGUAGE.to_string(),
            dir: "ltr".to_string(),
            rss_feed_path,
            theme: ThemeHead::of("light"),
            style: "modern".to_string(),
            indexable,
            bootstrap: None,
        }
    }

    /// The page it is written into.
    pub fn variant(&self, tag_manager: bool) -> PageVariant {
        PageVariant::new(tag_manager, !self.indexable, self.bootstrap.is_some())
    }

    /// Writes its value for `slot`, as the status page's view writes it.
    pub fn write(&self, slot: Slot, html: &mut String) {
        match slot {
            Slot::Title => write_escaped(html, &self.title),
            Slot::Description => write_escaped(html, &self.description),
            Slot::FaviconUrl => write_escaped(html, &self.favicon_url),
            Slot::Lang => write_escaped(html, or_else(&self.lang, "en")),
            Slot::Dir => html.push_str(if self.dir == "rtl" { "rtl" } else { "ltr" }),
            Slot::RssFeedPath => write_escaped(html, or_else(&self.rss_feed_path, "/rss")),
            Slot::Style => write_escaped(html, or_else(&self.style, "modern")),
            Slot::Bootstrap => html.push_str(self.bootstrap.as_deref().unwrap_or("null")),
            theme => self.theme.write(theme, html),
        }
    }
}

/// What Node renders a public dashboard's HTML with
/// (`PublicDashboardFrontendConfig`'s `getVariablesToRenderIndexPage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicDashboardHead {
    /// `title`.
    pub title: String,
    /// `description`.
    pub description: String,
    /// `dashboardTheme`.
    pub theme: ThemeHead,
    /// Whether search engines may keep the page: not where no dashboard answers.
    pub indexable: bool,
}

impl PublicDashboardHead {
    /// A dashboard's own.
    pub fn of(meta: PublicDashboardDocumentMeta) -> Self {
        Self {
            title: meta.title,
            description: meta.description,
            theme: ThemeHead::of(&meta.theme),
            indexable: true,
        }
    }

    /// Node's when no dashboard answers on the link (`PUBLIC_PAGE_NOT_FOUND`,
    /// `indexable: false`) or there is no dashboard's data to render: the page
    /// follows the visitor's device (`getDashboardThemeHead(null)`).
    pub fn fallback(indexable: bool) -> Self {
        Self {
            title: DEFAULT_PUBLIC_DASHBOARD_TITLE.to_string(),
            description: DEFAULT_PUBLIC_DASHBOARD_DESCRIPTION.to_string(),
            theme: ThemeHead::of("system"),
            indexable,
        }
    }

    /// Writes its value for `slot`, as the public dashboard's view writes it.
    pub fn write(&self, slot: Slot, html: &mut String) {
        match slot {
            Slot::Title => write_escaped(html, &self.title),
            Slot::Description => write_escaped(html, &self.description),
            theme => self.theme.write(theme, html),
        }
    }
}

/// `value`, or `default` where it is empty (the views' `value ? value : default`).
fn or_else<'a>(value: &'a str, default: &'a str) -> &'a str {
    if value.is_empty() {
        default
    } else {
        value
    }
}

/// What a form's own domain answers at a path (Node's `FormDomainPageAnswer`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormDomainPageAnswer {
    /// The form's page, at `/` (`FORM_DOMAIN_PAGE_PATH`).
    Page,
    /// Sent to the form's page with its query: every other page address.
    RedirectToPage,
    /// No page: an API address, left to the App's "not found".
    NotAPage,
}

/// `FORM_DOMAIN_NOT_A_PAGE_PREFIXES`.
pub const FORM_DOMAIN_NOT_A_PAGE_PREFIXES: &[&str] = &["/api"];

/// `getFormDomainPageAnswer`.
pub fn form_domain_page_answer(path: &str) -> FormDomainPageAnswer {
    if path == "/" {
        FormDomainPageAnswer::Page
    } else if is_route_reserved_against_spa_fallback(FORM_DOMAIN_NOT_A_PAGE_PREFIXES, path) {
        FormDomainPageAnswer::NotAPage
    } else {
        FormDomainPageAnswer::RedirectToPage
    }
}

/// `getFormDomainPageLocation`: the form's page, with the query the request
/// carried.
pub fn form_domain_page_location(query: Option<&str>) -> String {
    match query.filter(|query| !query.is_empty()) {
        Some(query) => format!("/?{query}"),
        None => "/".to_string(),
    }
}

/// `getFormDomainPageVariables`' title: the form's name, trimmed, or the
/// domain where it has none or cannot be shown.
pub fn form_domain_page_title(hostname: &str, form_name: Option<&str>) -> String {
    match js_trim(form_name.unwrap_or_default()) {
        "" => hostname.to_string(),
        name => name.to_string(),
    }
}

/// `FORM_DOMAIN_PAGE_HEADERS`' `Cache-Control`: kept by none.
pub const FORM_DOMAIN_PAGE_CACHE_CONTROL: &str = "no-cache, no-store, must-revalidate";

/// The `Host` a request names, as it was sent.
fn raw_host(request: &HeaderMap) -> &str {
    request
        .get(HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
}

/// Tailwind browser runtime tags injected when a status page needs runtime
/// Tailwind compilation (`status_page_loads_tailwind_runtime`) and the image
/// lacks a pre-rendered `*.tailwind.html` variant.
const STATUS_PAGE_TAILWIND_RUNTIME_TAGS: &str = concat!(
    r#"<link rel="preload" href="/status-page/assets/js/tailwind-3.4.5.js" as="script">"#,
    r#"<script src="/status-page/assets/js/tailwind-3.4.5.js"></script>"#,
    r#"<script src="/status-page/assets/js/tailwind-reading-direction.js"></script>"#,
);

/// Inserts the Tailwind browser runtime tags into a rendered status page HTML
/// document when `*.tailwind.html` is not present on disk.
fn inject_tailwind_runtime_tags(html: String) -> String {
    if html.contains("/status-page/assets/js/tailwind-3.4.5.js") {
        return html;
    }
    if let Some(pos) = html.find("</head>") {
        let mut out = String::with_capacity(html.len() + STATUS_PAGE_TAILWIND_RUNTIME_TAGS.len());
        out.push_str(&html[..pos]);
        out.push_str(STATUS_PAGE_TAILWIND_RUNTIME_TAGS);
        out.push_str(&html[pos..]);
        out
    } else {
        format!("{html}{STATUS_PAGE_TAILWIND_RUNTIME_TAGS}")
    }
}

impl FrontendHost {
    /// A status page's page (`renderFrontendIndexPage` of
    /// `StatusPageFrontendConfig`): the page a preview link names, else the
    /// one at the request's host.
    pub(super) async fn status_page(
        &self,
        site: &Site,
        uri: &Uri,
        request: &HeaderMap,
    ) -> Option<Response> {
        let path = uri.path();
        let preview = named_in_path(path, STATUS_PAGE_PREVIEW_SEGMENT)
            .or_else(|| (path == Frontend::StatusPage.route_prefix()).then_some(""));
        let raw_host_str = raw_host(request);
        let asked = preview.unwrap_or_else(|| request_hostname(raw_host_str));
        let data = match asked {
            "" => None,
            asked => {
                let resolver = &self.public_pages.resolver;
                resolver.resolve_status_page(asked, preview.is_some()).await
            }
        };
        let loads_tailwind_runtime = if site.has_tailwind_stylesheet {
            status_page_loads_tailwind_runtime(
                self.public_pages.resolver.as_ref(),
                (!raw_host_str.is_empty()).then_some(raw_host_str),
                &self.settings.host,
                preview.is_some(),
                data.as_ref(),
                site.tailwind_classes.as_ref(),
            )
            .await
        } else {
            false
        };
        let rss_feed_path = status_page_rss_feed_path(preview);
        let (status, head) = match data {
            // No such page (PUBLIC_PAGE_NOT_FOUND): the app still loads and
            // says so, from Node's defaults, as a 404 kept out of search results.
            Some(meta) if meta.is_archived_or_missing => (
                StatusCode::NOT_FOUND,
                StatusPageHead::fallback(rss_feed_path, false),
            ),
            Some(meta) => (
                StatusCode::OK,
                StatusPageHead::of(meta, rss_feed_path, preview.is_some()),
            ),
            // No page's data: a preview link is never indexed; a host of its
            // own fails open, as it does whenever the setting cannot be read.
            None => (
                StatusCode::OK,
                StatusPageHead::fallback(rss_feed_path, preview.is_none()),
            ),
        };
        let variant = head.variant(self.settings.tag_manager);
        let (page, inject_runtime) = if loads_tailwind_runtime {
            match site.tailwind_page(variant) {
                Some(tailwind_page) => (tailwind_page, false),
                None => (site.page(variant)?, true),
            }
        } else {
            (site.page(variant)?, false)
        };
        let mut response = if inject_runtime {
            let environment = self.environment.inline_script().await;
            let rendered = page.render(|slot, html| match slot {
                Slot::Environment => html.push_str(&environment),
                slot => head.write(slot, html),
            });
            let html = inject_tailwind_runtime_tags(rendered);
            let mut resp = Response::new(Body::from(html));
            let headers = resp.headers_mut();
            headers.insert(
                CONTENT_TYPE,
                HeaderValue::from_static("text/html; charset=utf-8"),
            );
            if page.has(Slot::Environment) {
                super::set_environment_cache_headers(headers);
            }
            resp
        } else {
            self.render(page, |slot, html| head.write(slot, html)).await
        };
        *response.status_mut() = status;
        let headers = response.headers_mut();
        StatusPageContentSecurityPolicy::apply(path, headers);
        if !head.indexable {
            headers.insert(
                "x-robots-tag",
                HeaderValue::from_static(NOINDEX_ROBOTS_DIRECTIVE),
            );
        }
        Some(response)
    }

    /// A public dashboard's page (`renderFrontendIndexPage` of
    /// `PublicDashboardFrontendConfig`): the dashboard a link names, else the
    /// one at the request's host.
    pub(super) async fn public_dashboard(
        &self,
        site: &Site,
        uri: &Uri,
        request: &HeaderMap,
    ) -> Option<Response> {
        let path = uri.path();
        let preview = named_in_path(path, PUBLIC_DASHBOARD_PREVIEW_SEGMENT)
            .or_else(|| (path == Frontend::PublicDashboard.route_prefix()).then_some(""));
        let asked = preview.unwrap_or_else(|| request_hostname(raw_host(request)));
        let data = match asked {
            "" => None,
            asked => {
                let resolver = &self.public_pages.resolver;
                resolver
                    .resolve_public_dashboard(asked, preview.is_some())
                    .await
            }
        };
        let (status, head) = match data {
            Some(meta) if meta.is_private_or_missing => {
                (StatusCode::NOT_FOUND, PublicDashboardHead::fallback(false))
            }
            Some(meta) => (StatusCode::OK, PublicDashboardHead::of(meta)),
            None => (StatusCode::OK, PublicDashboardHead::fallback(true)),
        };
        let variant = PageVariant::new(self.settings.tag_manager, !head.indexable, false);
        let page = site.page(variant)?;
        let mut response = self.render(page, |slot, html| head.write(slot, html)).await;
        *response.status_mut() = status;
        if !head.indexable {
            response.headers_mut().insert(
                "x-robots-tag",
                HeaderValue::from_static(NOINDEX_ROBOTS_DIRECTIVE),
            );
        }
        Some(response)
    }

    /// A host of a page's own (`registerCustomDomainFallback`): a public
    /// dashboard's, a form's, or else a status page's.
    pub(super) async fn custom_domain_page(
        &self,
        uri: &Uri,
        request: &HeaderMap,
        peer: Option<IpAddr>,
    ) -> Option<Response> {
        if should_skip_status_page_domain_fallback_route(uri.path()) {
            return None;
        }
        let raw_host = raw_host(request);
        match self
            .public_pages
            .resolver
            .resolve_custom_domain(raw_host)
            .await
        {
            Some(CustomDomainKind::DashboardDomain { .. }) => {
                let site = self.site(Frontend::PublicDashboard)?;
                return self.public_dashboard(site, uri, request).await;
            }
            // A form's, by the name the browser connected to: the raw `Host`,
            // never X-Forwarded-Host, which a caller writes.
            Some(CustomDomainKind::FormDomain) => {
                if let Some(hostname) = normalize_request_host(raw_host) {
                    return self.form_domain_page(&hostname, uri, request, peer).await;
                }
            }
            _ => {}
        }
        let site = self.site(Frontend::StatusPage)?;
        self.status_page(site, uri, request).await
    }

    /// A form's own domain (`serveFormDomainPage`): the form's page at the
    /// root, every other page address sent there, and an API address left to
    /// the App's "not found".
    async fn form_domain_page(
        &self,
        hostname: &str,
        uri: &Uri,
        request: &HeaderMap,
        peer: Option<IpAddr>,
    ) -> Option<Response> {
        match form_domain_page_answer(uri.path()) {
            FormDomainPageAnswer::NotAPage => return None,
            FormDomainPageAnswer::RedirectToPage => {
                return Some(redirect_to_form_domain_page(uri.query()));
            }
            FormDomainPageAnswer::Page => {}
        }
        let branding = self.feeds.branding.current_branding().await;
        let page = self
            .site(Frontend::Accounts)?
            .form_page_for_branding(branding.as_ref())?;
        let client_ip = self.public_pages.client_ip.resolve(request, peer);
        let form_name = self
            .public_pages
            .resolver
            .form_name_on_custom_domain(hostname, client_ip.as_deref())
            .await;
        let title = form_domain_page_title(hostname, form_name.as_deref());
        let mut response = self
            .render_with_env_and_branding(false, page, branding.as_ref(), |slot, html| {
                if slot == Slot::FormDomainPageTitle {
                    write_escaped(html, &title);
                }
            })
            .await;
        let headers = response.headers_mut();
        // Carrying the environment, it goes out as env.js does instead.
        if !page.has(Slot::Environment) {
            headers.insert(
                CACHE_CONTROL,
                HeaderValue::from_static(FORM_DOMAIN_PAGE_CACHE_CONTROL),
            );
        }
        headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
        headers.insert(X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
        Some(response)
    }
}

/// Express's `res.redirect(302, getFormDomainPageLocation(req.originalUrl))`:
/// its `Location` written through encodeurl, with the text body Express
/// sends a client that takes any type.
fn redirect_to_form_domain_page(query: Option<&str>) -> Response {
    let location = encode_url(&form_domain_page_location(query));
    let mut response = Response::new(Body::from(format!("Found. Redirecting to {location}")));
    *response.status_mut() = StatusCode::FOUND;
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    // An encoded URL is visible ASCII only: always a header value.
    let location = HeaderValue::from_str(&location).unwrap_or(HeaderValue::from_static("/"));
    headers.insert(LOCATION, location);
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inject_tailwind_runtime_tags_handles_head_missing_head_and_idempotency() {
        let with_head = "<html><head><title>Status</title></head><body>ok</body></html>";
        let injected = inject_tailwind_runtime_tags(with_head.to_string());
        assert!(injected.contains("/status-page/assets/js/tailwind-3.4.5.js"));
        assert!(injected.contains("</head><body>ok</body>"));
        // Idempotent when already present
        assert_eq!(inject_tailwind_runtime_tags(injected.clone()), injected);
        // Appends when </head> is missing
        let no_head = "<div>ok</div>";
        let appended = inject_tailwind_runtime_tags(no_head.to_string());
        assert!(appended.starts_with(no_head));
        assert!(appended.contains("tailwind-reading-direction.js"));
    }
}
