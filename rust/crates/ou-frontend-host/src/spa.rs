//! Static frontend SPA host for all 5 OneUptime SPAs (`/accounts`, `/dashboard`,
//! `/admin`, `/status-page`, `/public-dashboard`), exact segment-boundary
//! `RouteReservations`, neutral `ProductBranding` hook for `/manifest.json`,
//! custom-domain fallback dispatch, root feed/discovery endpoints, and static-allowlist
//! `/install/:name[/:file]` script host (`#13756`).

use crate::feeds::{StatusPageMaintenanceFeedData, StatusPageRssFeedData};
use crate::ingress::{
    apply_static_asset_headers, content_type_for_path, is_primary_host, serve_precompressed_file,
    static_asset_cache_key,
};
pub use crate::public_pages::inline_script_json;
use crate::public_pages::{
    is_uuid, read_frontend_tailwind_classes, status_page_loads_tailwind_runtime,
    StatusPageBootstrap,
};
use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use env_and_assets::escape_html;
use ou_config::EnvSource;
use routing::feed_limit_key;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

mod branding_and_resolver;
mod env_and_assets;
mod feeds;
mod install_scripts;
mod routing;

#[cfg(any(test, feature = "testing"))]
pub use branding_and_resolver::StaticProductBrandingProvider;
pub use branding_and_resolver::{
    apply_product_branding_to_manifest, replace_product_name_words, request_access_token,
    CustomDomainKind, DefaultProductBrandingProvider, FrontendDomainResolver, ProductBranding,
    ProductBrandingProvider, PublicDashboardDocumentMeta, RequestSession, SessionReadError,
    StatusPageDocumentMeta, DEFAULT_PRODUCT_NAME, NOT_A_MASTER_ADMIN_MESSAGE,
};
pub use env_and_assets::*;
pub use install_scripts::{
    get_install_script_entry, get_install_script_file, install_not_found_text, served_version,
    stamp_diagnose_script, InstallScriptEntry, InstallScriptHost, DIAGNOSE_SCRIPT_FILE,
    INSTALL_NOT_FOUND_HEADLINE, INSTALL_SCRIPTS, INSTALL_SCRIPTS_ROUTE, INSTALL_SCRIPT_FILE,
    TROUBLESHOOT_SCRIPT_FILE,
};
pub use routing::*;

/// Parameters for rendering one SPA HTML shell document.
struct SpaHtmlDocument<'a> {
    app: SpaApp,
    app_id: &'a str,
    title: &'a str,
    lang_dir: (&'a str, &'a str),
    extra_head: &'a str,
    extra_script: &'a str,
    force_tailwind_runtime: bool,
}

impl SpaHostState {
    /// Renders the served `env.js` payload, its JSON plain as getFrontendEnvironmentScript
    /// writes it: a script file of its own, no HTML around it.
    #[cfg(any(test, feature = "testing"))]
    pub fn render_env_js(&self) -> String {
        frontend_environment_script(&self.public_env_json().to_string())
    }

    /// The same script written into a page's HTML (getInlineFrontendEnvironmentScript): its
    /// JSON escaped for the `<script>` element it is in.
    fn render_inline_env_js(&self) -> String {
        frontend_environment_script(&inline_script_json(&self.public_env_json()))
    }

    /// The public environment as a JSON object.
    fn public_env_json(&self) -> serde_json::Value {
        serde_json::Value::Object(
            self.config
                .public_env
                .iter()
                .map(|(name, value)| (name.clone(), serde_json::Value::String(value.clone())))
                .collect(),
        )
    }

    /// Node's `ensureMasterAdminPageAccess`: the admin dashboard's page is
    /// refused to a session read as not a master admin's, and with the
    /// error when the session cannot be read. With no session, or an
    /// expired one, the page loads, and the app signs in or renews.
    async fn admin_page_refusal(&self, headers: &HeaderMap) -> Option<Response> {
        let (status, message) = match self.resolver.read_session(headers).await {
            Ok(RequestSession::Signed {
                is_master_admin: false,
            }) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                NOT_A_MASTER_ADMIN_MESSAGE.to_string(),
            ),
            Ok(_) => return None,
            Err(error) => (error.status, error.message),
        };
        let mut refusal_headers = HeaderMap::new();
        Self::apply_private_spa_headers(&mut refusal_headers);
        let body = serde_json::json!({ "message": message });
        Some((status, refusal_headers, axum::Json(body)).into_response())
    }

    fn apply_private_spa_headers(headers: &mut HeaderMap) {
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-cache, no-store, must-revalidate"),
        );
        headers.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
        headers.insert(
            HeaderName::from_static("x-xss-protection"),
            HeaderValue::from_static("1; mode=block"),
        );
    }

    /// A page of `app`'s: the environment, the Tailwind stylesheet its build compiled (Tailwind's
    /// runtime where it compiled none or `force_tailwind_runtime` is set) and the entry script its
    /// build named, as the app's `views/index.ejs` takes `tailwindStylesheetHref` and
    /// `entryScriptSrc`.
    fn render_spa_html(
        &self,
        app: SpaApp,
        app_id: &str,
        title: &str,
        lang_dir: (&str, &str),
        extra_head: &str,
        extra_script: &str,
    ) -> String {
        self.render_spa_html_document(SpaHtmlDocument {
            app,
            app_id,
            title,
            lang_dir,
            extra_head,
            extra_script,
            force_tailwind_runtime: false,
        })
    }

    fn render_spa_html_document(&self, doc: SpaHtmlDocument<'_>) -> String {
        let env_js = self.render_inline_env_js();
        let safe_title = escape_html(doc.title);
        let prefix = doc.app.route_prefix();
        let dist = self
            .config
            .app_public_dirs
            .get(&doc.app)
            .map(|public| public.join("dist"));
        let stylesheet = if doc.force_tailwind_runtime {
            None
        } else {
            dist.as_deref()
                .and_then(|dist| tailwind_stylesheet_href(dist, prefix))
        };
        let styles = match stylesheet {
            Some(href) => {
                format!(r#"<link rel="stylesheet" href="{href}" data-oneuptime-tailwind>"#)
            }
            None => format!(
                r#"<script src="{prefix}/assets/js/{TAILWIND_RUNTIME_FILE}"></script><script src="{prefix}/assets/js/tailwind-reading-direction.js"></script>"#
            ),
        };
        let entry = escape_html(&entry_script_src(dist.as_deref(), prefix));
        let (lang, dir) = doc.lang_dir;
        let app_id = doc.app_id;
        let extra_head = doc.extra_head;
        let extra_script = doc.extra_script;
        format!(
            r#"<!DOCTYPE html><html lang="{lang}" dir="{dir}"><head><meta charset="utf-8"><title>{safe_title}</title>{extra_head}<script>{env_js}</script>{extra_script}{styles}</head><body><div id="root" data-app="{app_id}"></div><script type="module" src="{entry}"></script></body></html>"#
        )
    }

    /// Serves a static file under `/<app>/dist/*` or `/<app>/assets/*`.
    /// Missing files ALWAYS answer `404 text/plain` with `Cache-Control: no-store` (NEVER SPA HTML).
    pub fn serve_spa_static_file(
        &self,
        app: SpaApp,
        host: &str,
        full_path: &str,
        accept_encoding: Option<&str>,
    ) -> Response {
        let is_primary = is_primary_host(Some(host), &self.config.primary_host);
        if app.primary_host_only() && !app.static_files_on_every_host() && !is_primary {
            return missing_static_file_response();
        }
        let prefix = app.route_prefix();
        let rel = full_path
            .strip_prefix(prefix)
            .unwrap_or(full_path)
            .trim_start_matches('/');
        let Some(root) = self.config.app_public_dirs.get(&app) else {
            return missing_static_file_response();
        };

        let is_hashed_immutable = static_asset_cache_key(host, full_path).is_some();
        let cache_control = if is_hashed_immutable {
            "public, max-age=31536000, immutable"
        } else {
            "public, max-age=0, must-revalidate"
        };

        // Try precompressed sibling first for compressible extensions
        if let Some(mut resp) = serve_precompressed_file(root, rel, accept_encoding, cache_control)
        {
            if is_hashed_immutable {
                apply_static_asset_headers(resp.status(), resp.headers_mut(), is_primary);
            } else {
                resp.headers_mut().insert(
                    header::X_CONTENT_TYPE_OPTIONS,
                    HeaderValue::from_static("nosniff"),
                );
            }
            return resp;
        }

        // Serve non-compressible files (e.g. woff2/png) directly if safely inside root
        let Some(path) = safe_join(root, rel) else {
            return missing_static_file_response();
        };
        let Ok(bytes) = std::fs::read(&path) else {
            return missing_static_file_response();
        };
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static(content_type_for_path(&path)),
        );
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static(cache_control),
        );
        if is_hashed_immutable {
            apply_static_asset_headers(StatusCode::OK, &mut headers, is_primary);
        } else {
            headers.insert(
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            );
        }
        (StatusCode::OK, headers, Bytes::from(bytes)).into_response()
    }

    /// Handles a request for a specific SPA path or custom-domain fallback (GET semantics).
    #[cfg(any(test, feature = "testing"))]
    pub async fn handle_request(
        &self,
        headers: &HeaderMap,
        uri: &Uri,
        client_ip: IpAddr,
    ) -> Response {
        self.handle_request_with_method(&Method::GET, headers, uri, client_ip)
            .await
    }

    /// Handles a request with its HTTP method (`GET` / `HEAD`), preserving headers and status
    /// while stripping the response body on `HEAD`.
    #[cfg(any(test, feature = "testing"))]
    pub async fn handle_request_with_method(
        &self,
        method: &Method,
        headers: &HeaderMap,
        uri: &Uri,
        client_ip: IpAddr,
    ) -> Response {
        let response = self.dispatch_request(headers, uri, client_ip).await;
        if method == Method::HEAD {
            let (parts, _body) = response.into_parts();
            return Response::from_parts(parts, Body::empty());
        }
        response
    }

    /// Handles status page RSS, maintenance calendar (`.ics`), and status page /
    /// public dashboard `llms.txt` routes (`/rss`, `/maintenance.ics`, `/llms.txt`,
    /// `/status-page/{id}/{rss,maintenance.ics,llms.txt}`,
    /// `/public-dashboard/{id}/llms.txt`). Returns `None` for any non-feed path or
    /// non-GET/HEAD method.
    pub async fn handle_feed_request(
        &self,
        method: &Method,
        headers: &HeaderMap,
        uri: &Uri,
        client_ip: IpAddr,
    ) -> Option<Response> {
        if method != Method::GET && method != Method::HEAD {
            return None;
        }
        let raw_host = headers
            .get(header::HOST)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let is_primary = is_primary_host(Some(raw_host), &self.config.primary_host);
        let response = self
            .dispatch_feed_request(headers, uri, raw_host, is_primary, client_ip)
            .await?;
        if method == Method::HEAD {
            let (parts, _body) = response.into_parts();
            return Some(Response::from_parts(parts, Body::empty()));
        }
        Some(response)
    }

    async fn dispatch_feed_request(
        &self,
        headers: &HeaderMap,
        uri: &Uri,
        raw_host: &str,
        is_primary: bool,
        client_ip: IpAddr,
    ) -> Option<Response> {
        let path = uri.path();
        match path {
            // The page is the one the host names, as Node's page data reads it.
            "/rss" => {
                let hostname = crate::public_pages::request_hostname(raw_host);
                return Some(
                    self.handle_rss(headers, uri, raw_host, hostname, false, client_ip)
                        .await,
                );
            }
            "/maintenance.ics" => {
                let hostname = crate::public_pages::request_hostname(raw_host);
                return Some(
                    self.handle_maintenance_ics(headers, uri, raw_host, hostname, false, client_ip)
                        .await,
                );
            }
            "/llms.txt" => {
                return Some(
                    self.handle_root_llms_txt(headers, raw_host, is_primary)
                        .await,
                );
            }
            _ => {}
        }

        // Subpath status-page / public-dashboard feeds & llms.txt
        if let Some(rest) = path.strip_prefix("/status-page/") {
            if let Some(id) = rest.strip_suffix("/rss") {
                if !id.is_empty() && !id.contains('/') {
                    return Some(
                        self.handle_rss(headers, uri, raw_host, id, true, client_ip)
                            .await,
                    );
                }
            }
            if let Some(id) = rest.strip_suffix("/maintenance.ics") {
                if !id.is_empty() && !id.contains('/') {
                    return Some(
                        self.handle_maintenance_ics(headers, uri, raw_host, id, true, client_ip)
                            .await,
                    );
                }
            }
            if let Some(id) = rest.strip_suffix("/llms.txt") {
                if !id.is_empty() && !id.contains('/') {
                    return Some(
                        self.handle_status_page_llms_txt(headers, raw_host, id, true)
                            .await,
                    );
                }
            }
        }
        if let Some(rest) = path.strip_prefix("/public-dashboard/") {
            if let Some(id) = rest.strip_suffix("/llms.txt") {
                if !id.is_empty() && !id.contains('/') {
                    return Some(
                        self.handle_public_dashboard_llms_txt(headers, raw_host, id, true)
                            .await,
                    );
                }
            }
        }
        None
    }

    async fn dispatch_request(
        &self,
        headers: &HeaderMap,
        uri: &Uri,
        client_ip: IpAddr,
    ) -> Response {
        let path = uri.path();
        // FormDomainPage & host dispatch strictly use raw `Host` header — NEVER `X-Forwarded-Host`!
        let raw_host = headers
            .get(header::HOST)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let is_primary = is_primary_host(Some(raw_host), &self.config.primary_host);
        let accept_encoding = headers
            .get(header::ACCEPT_ENCODING)
            .and_then(|v| v.to_str().ok());

        // Root static/feed/discovery endpoints
        match path {
            "/manifest.json" => return self.handle_manifest().await,
            "/service-worker.js" | "/sw.js" => return self.handle_service_worker(),
            "/browserconfig.xml" => return self.handle_browserconfig(),
            _ => {}
        }

        if let Some(feed_resp) = self
            .dispatch_feed_request(headers, uri, raw_host, is_primary, client_ip)
            .await
        {
            return feed_resp;
        }

        // Direct SPA prefix dispatch
        for app in [
            SpaApp::Accounts,
            SpaApp::Dashboard,
            SpaApp::Admin,
            SpaApp::StatusPage,
            SpaApp::PublicDashboard,
        ] {
            let prefix = app.route_prefix();
            if path == format!("{prefix}/env.js") {
                if app.primary_host_only() && !app.static_files_on_every_host() && !is_primary {
                    return StatusCode::NOT_FOUND.into_response();
                }
                return self.env_js_response();
            }
            if is_frontend_static_file_path(prefix, path) {
                return self.serve_spa_static_file(app, raw_host, path, accept_encoding);
            }
            if path == prefix || path.starts_with(&format!("{prefix}/")) {
                return self
                    .handle_spa_document(app, headers, path, raw_host, is_primary)
                    .await;
            }
        }

        // Primary host `/` fallback to Dashboard when !billing_enabled
        if is_primary {
            if should_skip_dashboard_fallback_route(path) {
                return (
                    StatusCode::NOT_FOUND,
                    [(header::CACHE_CONTROL, "no-store")],
                    "Not Found",
                )
                    .into_response();
            }
            return self
                .handle_spa_document(SpaApp::Dashboard, headers, path, raw_host, true)
                .await;
        }

        // Custom-domain fallback dispatch:
        // 1. Skip reserved prefixes
        if should_skip_status_page_domain_fallback_route(path) {
            return (
                StatusCode::NOT_FOUND,
                [(header::CACHE_CONTROL, "no-store")],
                "Not Found",
            )
                .into_response();
        }
        // 2. Custom-domain missing /dist/* or /assets/* -> 404 text/plain no-store
        if path.starts_with("/dist/") || path.starts_with("/assets/") {
            return self.serve_spa_static_file(
                SpaApp::StatusPage,
                raw_host,
                &format!("/status-page{path}"),
                accept_encoding,
            );
        }
        // 3. Dispatch order: DashboardDomain -> FormDomain (raw Host only!) -> StatusPage
        // (Frontend/Index.ts). A form's page is served at a raw Host `getRequestHost` reads as
        // a host - any other is the status page's - and each page is looked up by the host it
        // is asked for at, as Node's page data reads it.
        let hostname = crate::public_pages::request_hostname(raw_host);
        let kind = self.resolver.resolve_custom_domain(raw_host).await;
        let form_host = match kind {
            Some(CustomDomainKind::FormDomain) => {
                ou_http_kit::request_host::normalize_request_host(raw_host)
            }
            _ => None,
        };
        match (kind, form_host) {
            (Some(CustomDomainKind::DashboardDomain { .. }), _) => {
                self.render_public_dashboard_document(hostname, false).await
            }
            (_, Some(form_host)) => {
                let client_ip = client_ip.to_string();
                let title = self
                    .resolver
                    .form_name_on_custom_domain(&form_host, Some(&client_ip))
                    .await
                    .unwrap_or(form_host);
                self.render_form_domain_document(&title)
            }
            _ => {
                self.render_status_page_document(raw_host, hostname, path, false)
                    .await
            }
        }
    }

    fn request_protocol(&self, headers: &HeaderMap) -> &str {
        match headers
            .get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(',').next())
            .map(str::trim)
        {
            Some(p) if p.eq_ignore_ascii_case("https") => "https",
            Some(p) if p.eq_ignore_ascii_case("http") => "http",
            _ => self.config.http_protocol.as_str(),
        }
    }

    fn request_host_authority<'a>(&'a self, raw_host: &'a str) -> &'a str {
        let trimmed = raw_host.trim();
        if trimmed.is_empty() {
            self.config.primary_host.as_str()
        } else {
            trimmed
        }
    }

    async fn current_product_name(&self) -> String {
        let branding = self.branding.current_branding().await;
        branding
            .as_ref()
            .map_or(
                DEFAULT_PRODUCT_NAME,
                ProductBranding::effective_product_name,
            )
            .to_string()
    }

    /// `env.js` (`sendFrontendEnvironmentResponse`): JavaScript, kept by no browser or cache.
    fn env_js_response(&self) -> Response {
        (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "text/javascript"),
                (header::CACHE_CONTROL, FRONTEND_ENVIRONMENT_CACHE_CONTROL),
                (header::PRAGMA, "no-cache"),
                (header::EXPIRES, "0"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            ],
            self.render_env_js(),
        )
            .into_response()
    }

    async fn handle_spa_document(
        &self,
        app: SpaApp,
        headers: &HeaderMap,
        path: &str,
        raw_host: &str,
        is_primary: bool,
    ) -> Response {
        if app.primary_host_only() && !is_primary {
            return StatusCode::NOT_FOUND.into_response();
        }

        let branding = self.branding.current_branding().await;
        let product_name = branding.as_ref().map_or(
            DEFAULT_PRODUCT_NAME,
            ProductBranding::effective_product_name,
        );

        match app {
            SpaApp::Accounts => {
                if !self.config.billing_enabled
                    && path == "/accounts"
                    && self.resolver.needs_first_account_setup().await
                {
                    return (
                        StatusCode::FOUND,
                        [(header::LOCATION, "/accounts/register")],
                    )
                        .into_response();
                }
                let html = self.render_spa_html(
                    SpaApp::Accounts,
                    "accounts",
                    &format!("{product_name} Accounts"),
                    ("en", "ltr"),
                    "",
                    "",
                );
                let mut resp_headers = HeaderMap::new();
                resp_headers.insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("text/html; charset=utf-8"),
                );
                Self::apply_private_spa_headers(&mut resp_headers);
                (StatusCode::OK, resp_headers, html).into_response()
            }
            SpaApp::Dashboard => {
                let html = self.render_spa_html(
                    SpaApp::Dashboard,
                    "dashboard",
                    &format!("{product_name} Dashboard"),
                    ("en", "ltr"),
                    "",
                    "",
                );
                let mut resp_headers = HeaderMap::new();
                resp_headers.insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("text/html; charset=utf-8"),
                );
                Self::apply_private_spa_headers(&mut resp_headers);
                (StatusCode::OK, resp_headers, html).into_response()
            }
            SpaApp::Admin => {
                if let Some(refusal) = self.admin_page_refusal(headers).await {
                    return refusal;
                }
                let html = self.render_spa_html(
                    SpaApp::Admin,
                    "admin",
                    &format!("{product_name} Admin"),
                    ("en", "ltr"),
                    "",
                    "",
                );
                let mut resp_headers = HeaderMap::new();
                resp_headers.insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("text/html; charset=utf-8"),
                );
                Self::apply_private_spa_headers(&mut resp_headers);
                (StatusCode::OK, resp_headers, html).into_response()
            }
            SpaApp::StatusPage => {
                // A preview link names its page (`isStatusPagePreviewPath`); else the host does.
                // Bare `/status-page` (without a trailing slash) names no page, just like `/status-page/`.
                let (id_or_host, is_preview) = match path.strip_prefix("/status-page/") {
                    Some(rest) => (rest.split('/').next().unwrap_or_default(), true),
                    None if path == "/status-page" => ("", true),
                    None => (crate::public_pages::request_hostname(raw_host), false),
                };
                self.render_status_page_document(raw_host, id_or_host, path, is_preview)
                    .await
            }
            SpaApp::PublicDashboard => {
                // Bare `/public-dashboard` (without a trailing slash) names no dashboard, just like `/public-dashboard/`.
                let (id_or_host, is_preview) = match path.strip_prefix("/public-dashboard/") {
                    Some(rest) => (rest.split('/').next().unwrap_or_default(), true),
                    None if path == "/public-dashboard" => ("", true),
                    None => (crate::public_pages::request_hostname(raw_host), false),
                };
                self.render_public_dashboard_document(id_or_host, is_preview)
                    .await
            }
        }
    }

    async fn render_status_page_document(
        &self,
        raw_host: &str,
        id_or_host: &str,
        request_path: &str,
        is_preview_path: bool,
    ) -> Response {
        let mut resp_headers = HeaderMap::new();
        resp_headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        );
        resp_headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store, max-age=0"),
        );
        // Apply fallback StatusPage CSP ONLY on /status-page* (shared origin).
        // Omitted on custom-domain `/` so isolated custom JS remains supported!
        if is_status_page_fallback_document_path(request_path) {
            resp_headers.insert(
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static(STATUS_PAGE_FALLBACK_CSP),
            );
        }

        let resolved = self
            .resolver
            .resolve_status_page(id_or_host, is_preview_path)
            .await;

        let dist_dir = self
            .config
            .app_public_dirs
            .get(&SpaApp::StatusPage)
            .map(|public| public.join("dist"));
        let force_runtime = if dist_dir
            .as_deref()
            .and_then(|d| tailwind_stylesheet_href(d, SpaApp::StatusPage.route_prefix()))
            .is_some()
        {
            let sheet_classes = dist_dir.as_deref().and_then(read_frontend_tailwind_classes);
            status_page_loads_tailwind_runtime(
                self.resolver.as_ref(),
                (!raw_host.is_empty()).then_some(raw_host),
                &self.config.primary_host,
                is_preview_path,
                resolved.as_ref(),
                sheet_classes.as_ref(),
            )
            .await
        } else {
            false
        };

        // No page data - nothing names a page, or it could not be read - renders Node's
        // defaults: a 200, kept out of search results only on a preview link.
        let meta =
            resolved.unwrap_or_else(|| StatusPageDocumentMeta {
                allow_search_engine_indexing:
                    crate::public_pages::is_search_engine_indexing_allowed(is_preview_path, None),
                is_archived_or_missing: false,
                ..StatusPageDocumentMeta::not_found()
            });

        if meta.is_archived_or_missing {
            resp_headers.insert(
                HeaderName::from_static("x-robots-tag"),
                HeaderValue::from_static("noindex, nofollow"),
            );
            let html = self.render_spa_html_document(SpaHtmlDocument {
                app: SpaApp::StatusPage,
                app_id: "status-page",
                title: "Status Page Not Found",
                lang_dir: ("en", "ltr"),
                extra_head: "",
                extra_script: "",
                force_tailwind_runtime: force_runtime,
            });
            return (StatusCode::NOT_FOUND, resp_headers, html).into_response();
        }

        // Node writes the header only to keep a page out of search results
        // (`applyStatusPageRobotsHeader`).
        if !meta.allow_search_engine_indexing || is_preview_path {
            resp_headers.insert(
                HeaderName::from_static("x-robots-tag"),
                HeaderValue::from_static("noindex, nofollow"),
            );
        }

        let extra_head = format!(
            r#"<meta name="oneuptime-theme" content="{}"><meta name="oneuptime-visual-theme" content="{}">"#,
            escape_html(&meta.theme),
            escape_html(&meta.visual_theme)
        );
        let extra_script = meta
            .bootstrap
            .as_ref()
            .map_or_else(String::new, StatusPageBootstrap::inline_script_tag);
        let html = self.render_spa_html_document(SpaHtmlDocument {
            app: SpaApp::StatusPage,
            app_id: "status-page",
            title: &meta.title,
            lang_dir: (&meta.lang, &meta.dir),
            extra_head: &extra_head,
            extra_script: &extra_script,
            force_tailwind_runtime: force_runtime,
        });
        (StatusCode::OK, resp_headers, html).into_response()
    }

    async fn render_public_dashboard_document(
        &self,
        id_or_host: &str,
        is_preview: bool,
    ) -> Response {
        let mut resp_headers = HeaderMap::new();
        resp_headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        );
        resp_headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store, max-age=0"),
        );
        // No dashboard data renders Node's defaults, a 200.
        let meta = self
            .resolver
            .resolve_public_dashboard(id_or_host, is_preview)
            .await
            .unwrap_or_else(|| PublicDashboardDocumentMeta {
                is_private_or_missing: false,
                ..PublicDashboardDocumentMeta::not_found()
            });
        if meta.is_private_or_missing {
            // No dashboard answers on this link: the app still loads and says so, as a 404 kept
            // out of search results (applyPublicPageNotFound).
            resp_headers.insert(
                HeaderName::from_static("x-robots-tag"),
                HeaderValue::from_static("noindex, nofollow"),
            );
            let html = self.render_spa_html(
                SpaApp::PublicDashboard,
                "public-dashboard",
                "Dashboard Not Found",
                ("en", "ltr"),
                "",
                "",
            );
            return (StatusCode::NOT_FOUND, resp_headers, html).into_response();
        }
        let extra_head = format!(
            r#"<meta name="oneuptime-dashboard-theme" content="{}">"#,
            escape_html(&meta.theme)
        );
        let html = self.render_spa_html(
            SpaApp::PublicDashboard,
            "public-dashboard",
            &meta.title,
            ("en", "ltr"),
            &extra_head,
            "",
        );
        (StatusCode::OK, resp_headers, html).into_response()
    }

    fn render_form_domain_document(&self, title: &str) -> Response {
        let mut resp_headers = HeaderMap::new();
        resp_headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        );
        Self::apply_private_spa_headers(&mut resp_headers);
        let html = self.render_spa_html(
            SpaApp::Accounts,
            "accounts-form-domain",
            title,
            ("en", "ltr"),
            "",
            "",
        );
        (StatusCode::OK, resp_headers, html).into_response()
    }
}

fn missing_static_file_response() -> Response {
    (
        StatusCode::NOT_FOUND,
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        "Not Found",
    )
        .into_response()
}

fn public_text_error_response(
    status: StatusCode,
    message: &'static str,
    robots_directive: &'static str,
) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    headers.insert(
        HeaderName::from_static("x-robots-tag"),
        HeaderValue::from_static(robots_directive),
    );
    (status, headers, message).into_response()
}

enum MaintenanceEventQuery {
    All,
    Event(String),
    Invalid,
}

fn parse_maintenance_event_query(uri: &Uri) -> MaintenanceEventQuery {
    let Some(query) = uri.query() else {
        return MaintenanceEventQuery::All;
    };
    let Some((_, raw_val)) =
        url::form_urlencoded::parse(query.as_bytes()).find(|(k, _)| k == "event")
    else {
        return MaintenanceEventQuery::All;
    };
    let trimmed = raw_val.trim();
    if trimmed.is_empty() {
        return MaintenanceEventQuery::All;
    }
    if is_uuid(trimmed) {
        MaintenanceEventQuery::Event(trimmed.to_ascii_lowercase())
    } else {
        MaintenanceEventQuery::Invalid
    }
}

/// `rel` under `root`, decoded as express.static decodes a file's address (`send`'s
/// decodeURIComponent): `None` for one that does not decode, holds a NUL, or names a dotfile or
/// nothing at all.
fn safe_join(root: &Path, rel: &str) -> Option<PathBuf> {
    let rel = crate::ingress::decode_uri_component(rel)?;
    if rel.contains('\0') {
        return None;
    }
    let segments: Vec<&str> = rel.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    if segments.is_empty() || segments.iter().any(|s| s.starts_with('.')) {
        return None;
    }
    let mut joined = root.to_path_buf();
    for seg in segments {
        joined.push(seg);
    }
    joined.starts_with(root).then_some(joined)
}

#[cfg(test)]
mod spa_coverage_tests {
    use super::*;

    #[test]
    fn parse_maintenance_event_query_handles_unrelated_and_empty_params(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let no_query: Uri = "/maintenance.ics".parse()?;
        assert!(matches!(
            parse_maintenance_event_query(&no_query),
            MaintenanceEventQuery::All
        ));
        let unrelated: Uri = "/maintenance.ics?foo=bar".parse()?;
        assert!(matches!(
            parse_maintenance_event_query(&unrelated),
            MaintenanceEventQuery::All
        ));
        let blank_event: Uri = "/maintenance.ics?event=%20%20".parse()?;
        assert!(matches!(
            parse_maintenance_event_query(&blank_event),
            MaintenanceEventQuery::All
        ));
        let invalid: Uri = "/maintenance.ics?event=not-a-uuid".parse()?;
        assert!(matches!(
            parse_maintenance_event_query(&invalid),
            MaintenanceEventQuery::Invalid
        ));
        Ok(())
    }
}
