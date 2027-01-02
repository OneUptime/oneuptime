//! Complete Axum HTTP server mounting all `packages/Home` routes, blog APIs,
//! reseller inquiry API, books content API, sitemaps, RSS feeds, AI discovery,
//! `.well-known/*`, static assets, legacy redirects, and 404/500 pages (`#13771`, `#13772`, `#13773`).

use crate::accept::accept_header;
use crate::assets::{
    apply_public_cors_headers, build_product_icon_sprite, content_type_for_path,
    find_tailwind_stylesheet, generate_microsoft_identity_association, generate_nostr_well_known,
    generate_robots_txt, is_product_icon_sprite_path, is_tailwind_route_path,
    serve_precompressed_file, serve_product_icon_sprite, serve_tailwind_stylesheet,
    vendor_not_found, ProductIconSprite, StaticAssets, TailwindStylesheet, VendorAssets,
    INDEXNOW_KEY, INDEXNOW_KEY_PATH,
};
use crate::blog::{
    blog_page_path, blog_page_slice, blog_pagination_redirect_path, blog_tag_feed_path,
    blog_tag_page_path, blog_tag_page_path_of_tag, client_prefers_markdown,
    render_blog_post_markdown, resolve_blog_page_request, serialize_for_template, BlogPageRequest,
    BlogPost, BlogStore, BLOG_PAGE_SIZE,
};
use crate::books::BookStore;
use crate::catalog::{home_catalog, parse_raw_json, rewrite_json_origin, HomeCatalog};
use crate::github_stats::GitHubStatsStore;
use crate::js;
use crate::redirects::{legacy_redirect_target, redirect_preserving_query, EXPLICIT_REDIRECTS};
use crate::reseller::{ResellerInquiryService, RESELLER_INQUIRY_PATH};
use crate::routing::{ExpressRoutes, MarkdownCopy};
use crate::seo_feeds::FeedCache;
use crate::templates::{encode_uri, TemplateEngine, TemplateError};
use axum::body::Bytes;
use axum::extract::{
    ConnectInfo, DefaultBodyLimit, Path as AxumPath, Query, Request as AxumRequest, State,
};
use axum::http::{header, Extensions, HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post, MethodRouter};
use axum::{Json, Router};
use ou_config::{AppConfig, ConfigWarning, EnvSource};
use ou_runtime::{build_runtime_router, RuntimeState};
#[cfg(test)]
use ou_security::client_ip::MAX_IP_CANDIDATE_LENGTH;
use ou_security::client_ip::{
    canonicalize_ip, normalize_ip_candidate as security_normalize_ip_candidate,
    resolve_client_ip as security_resolve_client_ip,
};
use percent_encoding::percent_decode_str;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use tower::ServiceExt as _;

/// Default number of trusted reverse proxies appending to `X-Forwarded-For` (`TRUSTED_PROXY_HOPS`).
pub const DEFAULT_TRUSTED_PROXY_HOPS: usize = 1;

/// Default HSTS max-age in seconds (365 days, matching `DEFAULT_HSTS_MAX_AGE_SECONDS`).
pub const DEFAULT_HSTS_MAX_AGE_SECONDS: u64 = 365 * 24 * 60 * 60;

/// Maximum request body size accepted on `POST /resellers/contact` (64 KiB).
pub const RESELLER_INQUIRY_MAX_BODY_BYTES: usize = 64 * 1024;

/// Configuration for booting the `ou-home` marketing & blog server.
#[derive(Clone)]
pub struct HomeServerConfig {
    /// Canonical host name (e.g. `oneuptime.com` or `localhost`).
    pub host: String,
    /// Full base URL (`https://oneuptime.com` or `http://localhost:1444`).
    pub home_url: String,
    /// Whether Google Tag Manager scripts are rendered.
    pub enable_google_tag_manager: bool,
    /// Whether MCP OAuth is enabled (`!DISABLE_MCP_OAUTH`).
    pub mcp_oauth_enabled: bool,
    /// Path to `packages/Home/Static` directory (optional).
    pub static_dir: Option<PathBuf>,
    /// Path to `packages/Home/build/tailwind` directory (optional).
    pub tailwind_dir: Option<PathBuf>,
    /// Path to cloned `OneUptime/blog` checkout (optional).
    pub blog_root: PathBuf,
    /// Path to precomputed `blog-history` folder (optional).
    pub blog_history_root: Option<PathBuf>,
    /// Path to `Install.sh` script (optional).
    pub install_script_path: Option<PathBuf>,
    /// Path to `compose.quickstart.yml` (optional).
    pub compose_quickstart_path: Option<PathBuf>,
    /// Path to `compose.quickstart.seccomp.json` (optional).
    pub compose_seccomp_path: Option<PathBuf>,
    /// Path to `packages/Common/Static/Vendor` directory (optional).
    pub vendor_assets_dir: Option<PathBuf>,
    /// Path to `packages/Common/Static/Brand` directory (optional).
    pub brand_assets_dir: Option<PathBuf>,
    /// Path to `packages/Common/build/mermaid-browser` directory (optional).
    pub mermaid_assets_dir: Option<PathBuf>,
    /// Optional configured `RESELLER_INQUIRY_EMAIL`.
    pub reseller_inquiry_email: Option<String>,
    /// Internal notification service email endpoint.
    pub notification_email_url: String,
    /// Optional internal cluster key header for mail dispatch.
    pub cluster_key: Option<String>,
    /// Number of trusted reverse proxies in front of `oneuptime-home` appending to `X-Forwarded-For`.
    pub trusted_proxy_hops: usize,
    /// `Strict-Transport-Security` `max-age` in seconds when served over HTTPS (`HSTS_MAX_AGE_SECONDS`).
    pub hsts_max_age_seconds: u64,
}

impl std::fmt::Debug for HomeServerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HomeServerConfig")
            .field("host", &self.host)
            .field("home_url", &self.home_url)
            .field("enable_google_tag_manager", &self.enable_google_tag_manager)
            .field("mcp_oauth_enabled", &self.mcp_oauth_enabled)
            .field("static_dir", &self.static_dir)
            .field("tailwind_dir", &self.tailwind_dir)
            .field("blog_root", &self.blog_root)
            .field("blog_history_root", &self.blog_history_root)
            .field("install_script_path", &self.install_script_path)
            .field("compose_quickstart_path", &self.compose_quickstart_path)
            .field("compose_seccomp_path", &self.compose_seccomp_path)
            .field("vendor_assets_dir", &self.vendor_assets_dir)
            .field("brand_assets_dir", &self.brand_assets_dir)
            .field("mermaid_assets_dir", &self.mermaid_assets_dir)
            .field("reseller_inquiry_email", &self.reseller_inquiry_email)
            .field("notification_email_url", &self.notification_email_url)
            .field(
                "cluster_key",
                &self.cluster_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field("trusted_proxy_hops", &self.trusted_proxy_hops)
            .field("hsts_max_age_seconds", &self.hsts_max_age_seconds)
            .finish()
    }
}

impl Default for HomeServerConfig {
    fn default() -> Self {
        Self {
            host: "oneuptime.com".to_string(),
            home_url: "https://oneuptime.com".to_string(),
            enable_google_tag_manager: false,
            mcp_oauth_enabled: true,
            static_dir: None,
            tailwind_dir: None,
            blog_root: PathBuf::from("/usr/src/blog"),
            blog_history_root: None,
            install_script_path: None,
            compose_quickstart_path: None,
            compose_seccomp_path: None,
            vendor_assets_dir: None,
            brand_assets_dir: None,
            mermaid_assets_dir: None,
            reseller_inquiry_email: None,
            notification_email_url: "http://app:3002/api/notification/email/send".to_string(),
            cluster_key: None,
            trusted_proxy_hops: DEFAULT_TRUSTED_PROXY_HOPS,
            hsts_max_age_seconds: DEFAULT_HSTS_MAX_AGE_SECONDS,
        }
    }
}

/// Optional CLI directory overrides when constructing [`HomeServerConfig::from_env`].
#[derive(Debug, Clone, Default)]
pub struct HomeServerConfigOverrides {
    /// Override for `HOME_STATIC_DIR`.
    pub static_dir: Option<PathBuf>,
    /// Override for `HOME_TAILWIND_DIR`.
    pub tailwind_dir: Option<PathBuf>,
    /// Override for `BLOG_ROOT_PATH`.
    pub blog_dir: Option<PathBuf>,
}

fn first_existing_dir(candidates: &[&str]) -> Option<PathBuf> {
    candidates.iter().map(PathBuf::from).find(|p| p.is_dir())
}

fn first_existing_file(candidates: &[&str]) -> Option<PathBuf> {
    candidates.iter().map(PathBuf::from).find(|p| p.is_file())
}

fn resolve_opt_dir(
    cli_val: Option<PathBuf>,
    env: &EnvSource,
    env_key: &str,
    defaults: &[&str],
) -> Option<PathBuf> {
    cli_val
        .or_else(|| env.get_non_empty(env_key).map(PathBuf::from))
        .or_else(|| first_existing_dir(defaults))
}

fn resolve_opt_file(env: &EnvSource, env_key: &str, defaults: &[&str]) -> Option<PathBuf> {
    env.get_non_empty(env_key)
        .map(PathBuf::from)
        .or_else(|| first_existing_file(defaults))
}

impl HomeServerConfig {
    /// Builds `HomeServerConfig` from validated `AppConfig`, `EnvSource`, and optional CLI path
    /// overrides, auto-discovering standard container paths (`/usr/src/...`) when present on disk.
    /// Any setting that falls back to its default is appended to `warnings`.
    pub fn from_env(
        app_config: &AppConfig,
        env: &EnvSource,
        overrides: HomeServerConfigOverrides,
        warnings: &mut Vec<ConfigWarning>,
    ) -> Self {
        let host = app_config.host.clone();
        let home_url = format!("{}://{host}", app_config.http_protocol);
        // As `GoogleTagManagerEnabled` in EnvironmentConfig.ts: only where billing is on (exactly
        // "true"), so a self-hosted install never loads googletagmanager.com; on there by default.
        let billing_enabled = env.parse_switch("BILLING_ENABLED", false, true, warnings);
        let enable_gtm = billing_enabled
            && env.parse_switch("GOOGLE_TAG_MANAGER_ENABLED", true, false, warnings);
        let disable_mcp_oauth = env.parse_switch("DISABLE_MCP_OAUTH", false, false, warnings);
        let app_port = env.parse_port("APP_PORT", 3002, warnings);
        let api_host = env
            .get_non_empty("SERVER_APP_HOSTNAME")
            .map(|raw| {
                let trimmed = raw.trim();
                if trimmed.starts_with('[') {
                    if trimmed.contains("]:") {
                        trimmed.to_string()
                    } else {
                        format!("{trimmed}:{app_port}")
                    }
                } else if trimmed.contains(':') {
                    trimmed.to_string()
                } else {
                    format!("{trimmed}:{app_port}")
                }
            })
            .or_else(|| env.get_non_empty("APP_API_HOSTNAME"))
            .unwrap_or_else(|| format!("app:{app_port}"));

        let blog_root = overrides
            .blog_dir
            .or_else(|| env.get_non_empty("BLOG_ROOT_PATH").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("/usr/src/blog"));

        // Said when it falls back, as `TrustedProxyHops` in EnvironmentConfig.ts is.
        let trusted_proxy_hops = env.get_non_empty("TRUSTED_PROXY_HOPS").map_or(
            DEFAULT_TRUSTED_PROXY_HOPS,
            |raw| {
                raw.parse::<usize>().unwrap_or_else(|_| {
                    warnings.push(ConfigWarning {
                        key: "TRUSTED_PROXY_HOPS".to_string(),
                        message: format!(
                            "invalid proxy hop count '{raw}' (expected a whole number, 0 or more), falling back to {DEFAULT_TRUSTED_PROXY_HOPS}"
                        ),
                    });
                    DEFAULT_TRUSTED_PROXY_HOPS
                })
            },
        );
        let hsts_max_age_seconds = env
            .get_non_empty("HSTS_MAX_AGE_SECONDS")
            .and_then(|raw| {
                let trimmed = raw.trim();
                if !trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit()) {
                    trimmed.parse::<u64>().ok()
                } else {
                    None
                }
            })
            .unwrap_or(DEFAULT_HSTS_MAX_AGE_SECONDS);

        Self {
            host,
            home_url,
            enable_google_tag_manager: enable_gtm,
            mcp_oauth_enabled: !disable_mcp_oauth,
            static_dir: resolve_opt_dir(
                overrides.static_dir,
                env,
                "HOME_STATIC_DIR",
                &["/usr/src/app/Static", "Static"],
            ),
            tailwind_dir: resolve_opt_dir(
                overrides.tailwind_dir,
                env,
                "HOME_TAILWIND_DIR",
                &["/usr/src/app/build/tailwind", "build/tailwind"],
            ),
            blog_root,
            blog_history_root: resolve_opt_dir(
                None,
                env,
                "BLOG_HISTORY_PATH",
                &["/usr/src/blog-history"],
            ),
            install_script_path: resolve_opt_file(
                env,
                "INSTALL_SCRIPT_PATH",
                &["/usr/src/app/Scripts/Install.sh", "Scripts/Install.sh"],
            ),
            compose_quickstart_path: resolve_opt_file(
                env,
                "COMPOSE_QUICKSTART_PATH",
                &["/usr/src/compose.quickstart.yml", "compose.quickstart.yml"],
            ),
            compose_seccomp_path: resolve_opt_file(
                env,
                "COMPOSE_SECCOMP_PATH",
                &[
                    "/usr/src/compose.quickstart.seccomp.json",
                    "compose.quickstart.seccomp.json",
                ],
            ),
            vendor_assets_dir: resolve_opt_dir(
                None,
                env,
                "VENDOR_ASSETS_DIR",
                &["/usr/src/Common/Static/Vendor"],
            ),
            brand_assets_dir: resolve_opt_dir(
                None,
                env,
                "BRAND_ASSETS_DIR",
                &["/usr/src/Common/Static/Brand"],
            ),
            mermaid_assets_dir: resolve_opt_dir(
                None,
                env,
                "MERMAID_ASSETS_DIR",
                &["/usr/src/Common/build/mermaid-browser"],
            ),
            reseller_inquiry_email: env.get_non_empty("RESELLER_INQUIRY_EMAIL"),
            notification_email_url: format!("http://{api_host}/api/notification/email/send"),
            cluster_key: env.get_non_empty("ONEUPTIME_SECRET"),
            trusted_proxy_hops,
            hsts_max_age_seconds,
        }
    }
}

/// Shared state for all `ou-home` Axum route handlers.
#[derive(Debug)]
pub struct HomeState {
    pub config: HomeServerConfig,
    pub catalog: &'static HomeCatalog,
    pub templates: TemplateEngine,
    pub static_assets: Arc<StaticAssets>,
    pub vendor_assets: VendorAssets,
    pub tailwind: Option<TailwindStylesheet>,
    pub icon_sprite: Option<ProductIconSprite>,
    pub blog: BlogStore,
    pub books: BookStore,
    pub feeds: FeedCache,
    pub github_stats: GitHubStatsStore,
    pub reseller: ResellerInquiryService,
}

impl HomeState {
    /// Initializes `HomeState`, compiling all 295 templates and the product icon SVG sprite.
    pub fn new(config: HomeServerConfig) -> Result<Arc<Self>, String> {
        let reseller = ResellerInquiryService::new(
            config.reseller_inquiry_email.as_deref(),
            Some(config.home_url.clone()),
            config.notification_email_url.clone(),
            config.cluster_key.clone(),
        )?;
        Self::with_overrides(config, BookStore::new_http(), reseller)
    }

    /// Creates a `HomeState` with injectable `BookStore` and `ResellerInquiryService` (for testing).
    pub fn with_overrides(
        config: HomeServerConfig,
        books: BookStore,
        reseller: ResellerInquiryService,
    ) -> Result<Arc<Self>, String> {
        let static_assets = Arc::new(StaticAssets::new(config.static_dir.clone()));
        let vendor_assets = VendorAssets::new(
            config.vendor_assets_dir.clone(),
            config.brand_assets_dir.clone(),
            config.mermaid_assets_dir.clone(),
        );
        let assets_for_tmpl = static_assets.clone();
        let templates = TemplateEngine::new(
            Arc::new(move |p| assets_for_tmpl.versioned_path(p)),
            Arc::new(blog_tag_page_path_of_tag),
        )
        .map_err(template_err_to_string)?;
        let tailwind = config
            .tailwind_dir
            .as_deref()
            .and_then(find_tailwind_stylesheet);
        let icon_sprite = build_product_icon_sprite(&templates).ok();
        let blog = BlogStore::new(
            config.blog_root.clone(),
            config.blog_history_root.clone(),
            config.home_url.clone(),
        );
        let _ = blog.load_shipped_history();
        Ok(Arc::new(Self {
            config,
            catalog: home_catalog(),
            templates,
            static_assets,
            vendor_assets,
            tailwind,
            icon_sprite,
            blog,
            books,
            feeds: FeedCache::new(),
            github_stats: GitHubStatsStore::new(),
            reseller,
        }))
    }

    /// Builds the base template context injected into every marketing/blog view.
    pub fn base_context(&self, route_path: &str, extra: Map<String, Value>) -> Value {
        let mut ctx = Map::new();
        ctx.insert(
            "homeUrl".into(),
            Value::String(self.config.home_url.clone()),
        );
        ctx.insert(
            "seo".into(),
            self.catalog.seo_for_path(route_path, &self.config.home_url),
        );
        ctx.insert(
            "enableGoogleTagManager".into(),
            Value::Bool(self.config.enable_google_tag_manager),
        );
        ctx.insert(
            "tailwindStylesheetHref".into(),
            self.tailwind
                .as_ref()
                .map_or(Value::Null, |t| Value::String(t.href.clone())),
        );
        ctx.insert(
            "productIconSpriteHref".into(),
            self.icon_sprite
                .as_ref()
                .map_or(Value::Null, |s| Value::String(s.href.clone())),
        );
        ctx.insert(
            "frameworkGuides".into(),
            self.catalog.integrations.featured_cards.clone(),
        );
        ctx.insert(
            "airGappedProductLinks".into(),
            self.catalog.air_gapped.product_links.clone(),
        );
        ctx.insert(
            "githubStars".into(),
            self.github_stats
                .formatted_stars()
                .map_or(Value::Null, Value::String),
        );
        ctx.insert(
            "githubContributors".into(),
            Value::String(self.github_stats.formatted_contributors()),
        );
        ctx.insert(
            "githubCommits".into(),
            Value::String(self.github_stats.formatted_commits()),
        );
        for (k, v) in extra {
            ctx.insert(k, v);
        }
        Value::Object(ctx)
    }

    /// Renders a template with HTTP 200 HTML response, falling back to 500 `server-error.html.j2`.
    pub fn render_page(
        &self,
        template_name: &str,
        route_path: &str,
        extra: Map<String, Value>,
    ) -> Response {
        let ctx = self.base_context(route_path, extra);
        match self.templates.render(template_name, &ctx) {
            Ok(html) => (StatusCode::OK, Html(html)).into_response(),
            Err(err) => {
                tracing::error!("template render failed for {template_name}: {err}");
                self.render_server_error()
            }
        }
    }

    /// Renders the 404 `not-found.html.j2` page.
    pub fn render_not_found(&self) -> Response {
        self.render_error_page(
            "not-found.html.j2",
            "/404",
            StatusCode::NOT_FOUND,
            "<h1>404 Not Found</h1>",
        )
    }

    /// Renders the 500 `server-error.html.j2` page.
    pub fn render_server_error(&self) -> Response {
        self.render_error_page(
            "server-error.html.j2",
            "/500",
            StatusCode::INTERNAL_SERVER_ERROR,
            "<h1>500 Server Error</h1>",
        )
    }

    fn render_error_page(
        &self,
        template: &str,
        path: &str,
        status: StatusCode,
        fallback_html: &str,
    ) -> Response {
        let mut extra = Map::new();
        extra.insert("support".into(), Value::Bool(false));
        extra.insert("footerCards".into(), Value::Bool(true));
        extra.insert("cta".into(), Value::Bool(true));
        extra.insert("blackLogo".into(), Value::Bool(false));
        extra.insert("requestDemoCta".into(), Value::Bool(false));
        let ctx = self.base_context(path, extra);
        let html = self
            .templates
            .render(template, &ctx)
            .unwrap_or_else(|_| fallback_html.to_string());
        (status, Html(html)).into_response()
    }
}

fn template_err_to_string(err: TemplateError) -> String {
    err.to_string()
}

/// Simple product pages that only need `seo` + global locals.
const SIMPLE_PRODUCT_ROUTES: &[(&str, &str)] = &[
    ("/product/status-page", "status-page.html.j2"),
    ("/product/logs-management", "logs-management.html.j2"),
    ("/product/monitoring", "monitoring.html.j2"),
    ("/product/on-call", "on-call.html.j2"),
    ("/product/workflows", "workflows.html.j2"),
    ("/product/runbooks", "runbooks.html.j2"),
    (
        "/product/incident-management",
        "incident-management.html.j2",
    ),
    ("/product/ai-agent", "ai-agent.html.j2"),
    ("/product/metrics", "metrics.html.j2"),
    ("/product/kubernetes", "kubernetes.html.j2"),
    ("/product/openshift", "openshift.html.j2"),
    ("/product/docker", "docker.html.j2"),
    ("/product/podman", "podman.html.j2"),
    ("/product/host", "host.html.j2"),
    ("/product/proxmox", "proxmox.html.j2"),
    ("/product/data-security", "data-security.html.j2"),
    ("/product/storage-arrays", "storage-arrays.html.j2"),
    ("/product/xcp-ng", "xcp-ng.html.j2"),
    ("/product/vmware", "vmware.html.j2"),
    ("/product/ai-observability", "ai-observability.html.j2"),
    ("/product/data-observability", "data-observability.html.j2"),
    ("/product/ceph", "ceph.html.j2"),
    ("/product/openstack", "openstack.html.j2"),
    ("/product/docker-swarm", "docker-swarm.html.j2"),
    ("/product/iot", "iot.html.j2"),
    ("/product/network-monitoring", "network-monitoring.html.j2"),
    ("/product/observability", "observability.html.j2"),
    ("/product/topology", "topology.html.j2"),
    ("/product/security-events", "security-events.html.j2"),
    ("/product/services", "services.html.j2"),
    ("/product/profiles", "profiles.html.j2"),
    (
        "/product/scheduled-maintenance",
        "scheduled-maintenance.html.j2",
    ),
    ("/product/traces", "traces.html.j2"),
    ("/product/exceptions", "exceptions.html.j2"),
    ("/product/dashboards", "dashboards.html.j2"),
    ("/product/serverless", "serverless.html.j2"),
    ("/product/rum", "rum.html.j2"),
];

const SOLUTION_ROUTES: &[(&str, &str)] = &[
    ("/solutions/devops", "solutions/devops.html.j2"),
    ("/solutions/sre", "solutions/sre.html.j2"),
    ("/solutions/platform", "solutions/platform.html.j2"),
    ("/solutions/developers", "solutions/developers.html.j2"),
    (
        "/solutions/incident-response",
        "solutions/incident-response.html.j2",
    ),
    (
        "/solutions/uptime-monitoring",
        "solutions/uptime-monitoring.html.j2",
    ),
    (
        "/solutions/observability",
        "solutions/observability.html.j2",
    ),
    (
        "/solutions/status-communication",
        "solutions/status-communication.html.j2",
    ),
];

const INDUSTRY_ROUTES: &[(&str, &str)] = &[
    ("/industries/fintech", "industries/fintech.html.j2"),
    ("/industries/saas", "industries/saas.html.j2"),
    ("/industries/healthcare", "industries/healthcare.html.j2"),
    ("/industries/ecommerce", "industries/ecommerce.html.j2"),
    ("/industries/media", "industries/media.html.j2"),
    ("/industries/government", "industries/government.html.j2"),
];

const LEGAL_SECTIONS: &[&str] = &[
    "terms",
    "privacy",
    "code-of-conduct",
    "contact",
    "subprocessors",
    "dpa",
    "ccpa",
    "cookies",
    "hipaa",
    "dmca",
    "pci",
    "iso-27001",
    "iso-27017",
    "iso-27018",
    "soc-2",
    "soc-3",
    "vpat",
    "data-residency",
    "gdpr",
    "21-cfr-part-11",
    "gamp-5",
    "annex-11",
    "iso-9001",
    "gxp-cloud",
    "csa-star",
    "fedramp",
    "sla",
    "security",
    "deprecation-policy",
];

/// The home router's routes, each also added to the routes Express would match a request
/// to (`routing.rs`), in the order Node's server registers them.
struct HomeRoutes {
    router: Router<Arc<HomeState>>,
    express: ExpressRoutes,
}

impl HomeRoutes {
    fn get(mut self, path: &str, method_router: MethodRouter<Arc<HomeState>>) -> Self {
        self.express.add(Method::GET, path);
        self.router = self.router.route(path, method_router);
        self
    }

    fn post(mut self, path: &str, method_router: MethodRouter<Arc<HomeState>>) -> Self {
        self.express.add(Method::POST, path);
        self.router = self.router.route(path, method_router);
        self
    }

    /// A route of Node's that another answers here, as it answers: `handle_fallback` for a
    /// parameter inside a segment, which axum does not take, or a wildcard beside which
    /// axum takes no parameter.
    fn answered_elsewhere(mut self, path: &str) -> Self {
        self.express.add(Method::GET, path);
        self
    }

    /// The air-gapped topics' pages: a route of Node's for each, one with a parameter here.
    fn air_gapped_topics(mut self, catalog: &HomeCatalog) -> Self {
        for topic in catalog.air_gapped.topics.keys() {
            self.express
                .add(Method::GET, &format!("/enterprise/air-gapped/{topic}"));
        }
        self.router = self.router.route(
            "/enterprise/air-gapped/{topic}",
            get(handle_enterprise_air_gapped_topic),
        );
        self
    }

    /// Node's route for the pages' Markdown copies, which `markdown_copy_middleware`
    /// answers here.
    fn markdown_copies(mut self) -> Self {
        self.express.add_markdown_copies();
        self
    }
}

/// Builds the complete `ou-home` Axum router wrapped with `ou-runtime` health/metrics probes.
///
/// Routes are added in the order Node's server registers them (Common's StartServer, then
/// `API/BlogAPI.ts`, then `Routes.ts`), which is the order Express tries them in.
pub fn build_home_router(state: Arc<HomeState>, runtime_state: RuntimeState) -> Router {
    let mut r = HomeRoutes {
        router: Router::new(),
        express: ExpressRoutes::default(),
    }
    // --- Shared Vendor, Brand & Mermaid Browser Assets (`/oneuptime-assets/*`) ---
    .get("/oneuptime-assets", get(handle_vendor_assets_missing))
    .get("/oneuptime-assets/{*rest}", get(handle_vendor_assets))
    // --- Blog API routes (`API/BlogAPI.ts`) ---
    .get("/blog/post/{file}", get(handle_blog_post_redirect))
    .get("/blog/post/{file}/view", get(handle_blog_post_view))
    .get(
        "/blog/post/{file}/validation-summary",
        get(handle_blog_validation_summary),
    )
    .get("/blog/post/{file}/markdown", get(handle_blog_post_markdown))
    .get(
        "/blog/post/{post_name}/{file_name}",
        get(handle_blog_post_asset),
    )
    .answered_elsewhere("/blog/tag/{tag_slug}/rss.xml")
    .answered_elsewhere("/blog/tag/{tag_slug}")
    .get("/blog/tag/{*rest}", get(handle_blog_tag_wildcard))
    .get("/blog", get(handle_blog_list))
    // --- AI discovery & machine-readable data ---
    .get("/llms.txt", get(handle_llms_txt))
    .get("/llms-full.txt", get(handle_llms_full_txt))
    .get("/.well-known/mcp.json", get(handle_well_known_mcp))
    .get("/.well-known/nostr.json", get(handle_well_known_nostr))
    .get(
        "/.well-known/microsoft-identity-association.json",
        get(handle_well_known_ms),
    )
    .get(
        "/.well-known/microsoft-identity-association",
        get(handle_well_known_ms),
    )
    .get("/data/pricing.json", get(handle_data_pricing))
    .get("/data/products.json", get(handle_data_products))
    .get("/data/reviews.json", get(handle_data_reviews))
    .get("/data/claims.json", get(handle_data_claims))
    .get("/data/compare.json", get(handle_data_compare_index))
    .get("/data/compare/{product}", get(handle_data_compare_product))
    .markdown_copies()
    // --- Core pages ---
    .get("/", get(handle_index))
    // --- Installer files ---
    .get(
        "/infrastructure-agent/install.sh",
        get(handle_infra_agent_install_redirect),
    )
    .get("/install.sh", get(handle_install_sh))
    .get("/compose.quickstart.yml", get(handle_compose_quickstart))
    .get(
        "/compose.quickstart.seccomp.json",
        get(handle_compose_seccomp),
    )
    .get("/support", get(handle_support))
    .get("/books", get(handle_books))
    .get("/books/{slug}/content.json", get(handle_book_content))
    .get("/oss-friends", get(handle_oss_friends))
    .get("/pricing", get(handle_pricing))
    .get("/enterprise/demo", get(handle_demo))
    .get("/resellers", get(handle_resellers))
    .post(
        RESELLER_INQUIRY_PATH,
        post(handle_reseller_inquiry_post)
            .layer(DefaultBodyLimit::max(RESELLER_INQUIRY_MAX_BODY_BYTES))
            // Node has no GET route here: a GET is a page it does not have.
            .get(handle_fallback),
    )
    .get("/about", get(handle_about))
    .get("/trust", get(handle_trust))
    // --- Data-backed product & tool pages ---
    .get("/product/databases", get(handle_product_databases))
    .get("/product/queues", get(handle_product_queues))
    .get("/product/app-platforms", get(handle_product_app_platforms))
    .get("/product/cloud", get(handle_product_cloud))
    .get("/tool/mcp-server", get(handle_tool_mcp_server))
    .get("/tool/cli", get(handle_tool_cli))
    // --- Enterprise & Air-Gapped ---
    .get("/enterprise/overview", get(handle_enterprise_overview))
    .get(
        "/enterprise/self-hosted",
        get(handle_enterprise_self_hosted),
    )
    .get("/enterprise/air-gapped", get(handle_enterprise_air_gapped))
    .air_gapped_topics(state.catalog)
    // --- Compare & Integrations ---
    .get("/compare", get(handle_compare_index))
    .get("/compare/{product}", get(handle_compare_product))
    .get("/integrations", get(handle_integrations_index))
    .get(
        "/integrations/opentelemetry/{framework}",
        get(handle_otel_guide),
    )
    // --- Sitemaps, Blog RSS, IndexNow, Robots ---
    .get("/sitemap.xml", get(handle_sitemap_index))
    .get("/sitemap-pages.xml", get(handle_sitemap_pages))
    .get("/sitemap-compare.xml", get(handle_sitemap_compare))
    .get(
        "/sitemap-integrations.xml",
        get(handle_sitemap_integrations),
    )
    .answered_elsewhere("/sitemap-tags-{page}.xml")
    .answered_elsewhere("/sitemap-blog-{page}.xml")
    .get("/blog/rss.xml", get(handle_blog_main_rss))
    .get(INDEXNOW_KEY_PATH, get(handle_indexnow_key))
    .get("/robots.txt", get(handle_robots_txt));

    // Simple product, solution, and industry pages
    for &(route_path, tmpl) in SIMPLE_PRODUCT_ROUTES
        .iter()
        .chain(SOLUTION_ROUTES.iter())
        .chain(INDUSTRY_ROUTES.iter())
    {
        r = r.get(
            route_path,
            get(move |State(st): State<Arc<HomeState>>| async move {
                st.render_page(tmpl, route_path, Map::new())
            }),
        );
    }

    // All 29 legal document pages
    for &section in LEGAL_SECTIONS {
        let route_path = format!("/legal/{section}");
        r = r.get(
            &route_path,
            get(move |State(st): State<Arc<HomeState>>| async move {
                let mut extra = Map::new();
                extra.insert("support".into(), Value::Bool(false));
                extra.insert("footerCards".into(), Value::Bool(true));
                extra.insert("cta".into(), Value::Bool(true));
                extra.insert("blackLogo".into(), Value::Bool(false));
                extra.insert("requestDemoCta".into(), Value::Bool(false));
                extra.insert("section".into(), Value::String(section.to_string()));
                st.render_page("legal.html.j2", &format!("/legal/{section}"), extra)
            }),
        );
    }

    // All 29 explicit 301 short-path redirects
    for &(from, to) in EXPLICIT_REDIRECTS {
        r = r.get(
            from,
            get(move |uri: Uri| async move {
                redirect_preserving_query(&uri, to, StatusCode::MOVED_PERMANENTLY)
            }),
        );
    }

    // Fallback handles `/css/tailwind.<hash>.css`, `/img/product-icons.<hash>.svg`,
    // `/sitemap-blog-<n>.xml`, `/sitemap-tags-<n>.xml` (410), static files, legacy 301s, and 404;
    // `markdown_copy_middleware` the pages' Markdown copies (`/*.md`).
    let HomeRoutes { router, express } = r;
    let home_router = router
        .fallback(handle_fallback)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            markdown_copy_middleware,
        ))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            security_headers_middleware,
        ))
        // Reached through the fallback below, unrouted: the route each request matched is
        // noted here for the HTTP metrics (`http.route`), as Express's `req.route` named it.
        .layer(middleware::from_fn(ou_runtime::http_metrics_middleware))
        .with_state(state);
    // Each request reaches the route Express would have given it (`routing.rs`), whatever
    // the case of its path and with or without one trailing slash.
    let express = Arc::new(express);
    let app =
        Router::new().fallback_service(home_router.map_request(move |mut request: AxumRequest| {
            express.rewrite(&mut request);
            request
        }));
    build_runtime_router(runtime_state, app)
}

/// Normalizes a `Host` header or configured `HOST` into a lower-case hostname without port or trailing dot.
fn normalize_hostname(authority: &str) -> Option<String> {
    let value = authority.trim();
    if value.is_empty()
        || value
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '@' | ',' | '\\'))
    {
        return None;
    }
    let host_part = if let Some(rest) = value.strip_prefix('[') {
        let end = rest.find(']')?;
        let after = &rest[end + 1..];
        if !after.is_empty() && !after.starts_with(':') {
            return None;
        }
        if let Some(port) = after.strip_prefix(':') {
            if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
        }
        &rest[..end]
    } else if let Some((h, port)) = value.rsplit_once(':') {
        // `host:port`; any other colon (an unbracketed IPv6 address, an empty or
        // non-numeric port) is not a host.
        if h.contains(':') || port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        h
    } else {
        value
    };
    let trimmed = host_part.trim_end_matches('.').to_ascii_lowercase();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

/// Returns `true` when HSTS must never be pinned for `hostname` (`localhost`, `*.localhost`, or IP literal).
fn is_never_pinned_hsts_host(hostname: &str) -> bool {
    hostname == "localhost"
        || hostname.ends_with(".localhost")
        || hostname.parse::<IpAddr>().is_ok()
}

/// Computes the `Strict-Transport-Security` header value matching `RequestTransport.getStrictTransportSecurity`.
pub fn strict_transport_security_for_request(
    config: &HomeServerConfig,
    headers: &HeaderMap,
) -> Option<String> {
    if !config.home_url.to_ascii_lowercase().starts_with("https://") {
        return None;
    }
    let configured_host = normalize_hostname(&config.host)?;
    if is_never_pinned_hsts_host(&configured_host) {
        return None;
    }
    let req_host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .and_then(normalize_hostname)?;
    if req_host != configured_host {
        return None;
    }
    Some(format!("max-age={}", config.hsts_max_age_seconds))
}

/// Sets baseline defensive HTTP headers (`X-Content-Type-Options`, `X-Frame-Options`, `Referrer-Policy`,
/// and `Strict-Transport-Security` on HTTPS installation requests), matching `StartServer.ts`.
async fn security_headers_middleware(
    State(st): State<Arc<HomeState>>,
    req: AxumRequest,
    next: Next,
) -> Response {
    let hsts = strict_transport_security_for_request(&st.config, req.headers())
        .and_then(|value| HeaderValue::from_str(&value).ok());
    let mut resp = next.run(req).await;
    // A header the handler already set is kept.
    let headers = resp.headers_mut();
    headers
        .entry(header::X_CONTENT_TYPE_OPTIONS)
        .or_insert(HeaderValue::from_static("nosniff"));
    headers
        .entry(header::X_FRAME_OPTIONS)
        .or_insert(HeaderValue::from_static("SAMEORIGIN"));
    headers
        .entry(header::REFERRER_POLICY)
        .or_insert(HeaderValue::from_static("strict-origin-when-cross-origin"));
    if let Some(hsts) = hsts {
        headers
            .entry(HeaderName::from_static("strict-transport-security"))
            .or_insert(hsts);
    }
    resp
}

// ============================================================================
// Route Handlers
// ============================================================================

async fn handle_vendor_assets_missing() -> Response {
    vendor_not_found()
}

async fn handle_vendor_assets(
    State(st): State<Arc<HomeState>>,
    AxumPath(rest): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    st.vendor_assets.serve(&rest, &headers)
}

async fn handle_index(State(st): State<Arc<HomeState>>) -> Response {
    let mut extra = Map::new();
    extra.insert("support".into(), Value::Bool(false));
    extra.insert("footerCards".into(), Value::Bool(true));
    extra.insert("cta".into(), Value::Bool(true));
    extra.insert("blackLogo".into(), Value::Bool(false));
    extra.insert("requestDemoCta".into(), Value::Bool(false));
    extra.insert("reviewsList1".into(), st.catalog.reviews.list1.clone());
    extra.insert("reviewsList2".into(), st.catalog.reviews.list2.clone());
    extra.insert("reviewsList3".into(), st.catalog.reviews.list3.clone());
    extra.insert("airGapped".into(), st.catalog.air_gapped.hub.clone());
    st.render_page("index.html.j2", "/", extra)
}

async fn handle_support(State(st): State<Arc<HomeState>>) -> Response {
    st.render_page("support.html.j2", "/support", Map::new())
}

async fn handle_books(State(st): State<Arc<HomeState>>) -> Response {
    let mut extra = Map::new();
    // The embedded catalog always has a primary book; the page cannot render without one.
    extra.insert(
        "book".into(),
        serialize_for_template(&st.catalog.primary_book()),
    );
    extra.insert(
        "bookAssets".into(),
        serialize_for_template(&st.static_assets.book_page_assets()),
    );
    st.render_page("books.html.j2", "/books", extra)
}

async fn handle_book_content(
    State(st): State<Arc<HomeState>>,
    AxumPath(slug): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    st.books.handle_content_request(&slug, &headers).await
}

async fn handle_oss_friends(State(st): State<Arc<HomeState>>) -> Response {
    let mut extra = Map::new();
    extra.insert(
        "ossFriends".into(),
        Value::Array(st.catalog.oss_friends.friends.clone()),
    );
    extra.insert(
        "categories".into(),
        serialize_for_template(&st.catalog.oss_friends.categories),
    );
    st.render_page("oss-friends.html.j2", "/oss-friends", extra)
}

async fn handle_pricing(State(st): State<Arc<HomeState>>) -> Response {
    let mut extra = Map::new();
    extra.insert("pricing".into(), st.catalog.pricing.raw.clone());
    extra.insert(
        "watchedTables".into(),
        st.catalog.pricing.watched_table_pricing.clone(),
    );
    extra.insert(
        "cloudMarketplaces".into(),
        st.catalog.pricing.cloud_marketplaces.clone(),
    );
    st.render_page("pricing.html.j2", "/pricing", extra)
}

async fn handle_demo(State(st): State<Arc<HomeState>>) -> Response {
    let mut extra = Map::new();
    extra.insert("support".into(), Value::Bool(false));
    extra.insert("footerCards".into(), Value::Bool(false));
    extra.insert("cta".into(), Value::Bool(false));
    extra.insert("blackLogo".into(), Value::Bool(true));
    extra.insert("requestDemoCta".into(), Value::Bool(false));
    extra.insert("reviewsList1".into(), st.catalog.reviews.list1.clone());
    extra.insert("reviewsList2".into(), st.catalog.reviews.list2.clone());
    extra.insert("reviewsList3".into(), st.catalog.reviews.list3.clone());
    st.render_page("demo.html.j2", "/enterprise/demo", extra)
}

async fn handle_resellers(State(st): State<Arc<HomeState>>) -> Response {
    let mut extra = Map::new();
    extra.insert(
        "resellers".into(),
        st.catalog.resellers_content_with_inbox(&st.reseller.inbox),
    );
    st.render_page("resellers.html.j2", "/resellers", extra)
}

async fn handle_reseller_inquiry_post(
    State(st): State<Arc<HomeState>>,
    extensions: Extensions,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let peer_ip = extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(addr)| addr.ip());
    let client_ip = extract_client_ip(&headers, peer_ip, st.config.trusted_proxy_hops);
    st.reseller
        .handle_post(&headers, client_ip.as_deref(), &body)
        .await
}

/// Normalizes a single IP candidate from `X-Forwarded-For` or a socket address, delegating
/// to `ou_security::client_ip` with strict IPv4 port digit validation and canonical IPv4/IPv6
/// formatting (unwrapping `::ffff:0:0/96` IPv4-mapped addresses).
pub fn normalize_ip_candidate(candidate: &str) -> Option<String> {
    let trimmed = candidate
        .trim()
        .trim_start_matches('"')
        .trim_end_matches('"')
        .trim();
    if !trimmed.starts_with('[') && trimmed.contains('.') && trimmed.matches(':').count() == 1 {
        let (_, port) = trimmed.split_once(':')?;
        if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    let normalized = security_normalize_ip_candidate(Some(candidate))?;
    match normalized.parse::<IpAddr>().ok()? {
        IpAddr::V4(v4) => Some(v4.to_string()),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => Some(v4.to_string()),
            None => Some(canonicalize_ip(&normalized)),
        },
    }
}

/// Resolves the trustworthy client IP from the RIGHT-hand end of `X-Forwarded-For` using
/// `trusted_proxy_hops`, delegating to `ou_security::client_ip::resolve_client_ip`.
///
/// Never trusts caller-spoofable headers (`CF-Connecting-IP`, leftmost `X-Forwarded-For`, or
/// `X-Real-IP`). Fails closed to `None` when the entry at the trusted hop position is unparseable.
pub fn extract_client_ip(
    headers: &HeaderMap,
    peer_ip: Option<IpAddr>,
    trusted_proxy_hops: usize,
) -> Option<String> {
    if trusted_proxy_hops > 0 {
        let mut xff_lines = headers.get_all("x-forwarded-for").iter();
        if xff_lines.next().is_some()
            && xff_lines.next().is_some()
            && headers
                .get_all("x-forwarded-for")
                .iter()
                .all(|line| line.to_str().is_ok_and(|s| s.trim().is_empty()))
        {
            return None;
        }
    }
    let resolved = security_resolve_client_ip(headers, peer_ip, trusted_proxy_hops)?;
    normalize_ip_candidate(&resolved)
}

async fn handle_about(State(st): State<Arc<HomeState>>) -> Response {
    let mut extra = Map::new();
    extra.insert(
        "contributors".into(),
        serialize_for_template(&st.github_stats.contributors()),
    );
    st.render_page("about.html.j2", "/about", extra)
}

async fn handle_trust(State(st): State<Arc<HomeState>>) -> Response {
    let mut extra = Map::new();
    extra.insert("footerCards".into(), Value::Bool(true));
    extra.insert("support".into(), Value::Bool(false));
    extra.insert("cta".into(), Value::Bool(true));
    extra.insert("blackLogo".into(), Value::Bool(false));
    extra.insert("requestDemoCta".into(), Value::Bool(false));
    extra.insert("claimStatuses".into(), st.catalog.claims.statuses.clone());
    extra.insert("claimsMatrix".into(), st.catalog.claims.matrix.clone());
    extra.insert(
        "claimsUnderReviewCount".into(),
        json!(st.catalog.claims.under_review_count),
    );
    st.render_page("trust.html.j2", "/trust", extra)
}

async fn handle_infra_agent_install_redirect(uri: Uri) -> Response {
    redirect_preserving_query(
        &uri,
        "/docs/static/scripts/infrastructure-agent/install.sh",
        StatusCode::FOUND,
    )
}

async fn handle_install_sh(State(st): State<Arc<HomeState>>, headers: HeaderMap) -> Response {
    serve_optional_file(
        st.config.install_script_path.as_deref(),
        "text/plain; charset=utf-8",
        &headers,
        &st,
    )
}

async fn handle_compose_quickstart(
    State(st): State<Arc<HomeState>>,
    headers: HeaderMap,
) -> Response {
    serve_optional_file(
        st.config.compose_quickstart_path.as_deref(),
        "text/yaml; charset=utf-8",
        &headers,
        &st,
    )
}

async fn handle_compose_seccomp(State(st): State<Arc<HomeState>>, headers: HeaderMap) -> Response {
    serve_optional_file(
        st.config.compose_seccomp_path.as_deref(),
        "application/json; charset=utf-8",
        &headers,
        &st,
    )
}

fn serve_optional_file(
    path: Option<&std::path::Path>,
    content_type: &str,
    headers: &HeaderMap,
    st: &HomeState,
) -> Response {
    if let Some(p) = path {
        if let Some(resp) =
            serve_precompressed_file(p, content_type, "public, max-age=300", headers)
        {
            return resp;
        }
    }
    st.render_not_found()
}

async fn handle_product_databases(State(st): State<Arc<HomeState>>) -> Response {
    let mut extra = Map::new();
    extra.insert("databases".into(), st.catalog.databases.clone());
    st.render_page("databases.html.j2", "/product/databases", extra)
}

async fn handle_product_queues(State(st): State<Arc<HomeState>>) -> Response {
    let mut extra = Map::new();
    extra.insert("queues".into(), st.catalog.queues.clone());
    st.render_page("queues.html.j2", "/product/queues", extra)
}

async fn handle_product_app_platforms(State(st): State<Arc<HomeState>>) -> Response {
    let mut extra = Map::new();
    extra.insert("appPlatforms".into(), st.catalog.app_platforms.clone());
    st.render_page("app-platforms.html.j2", "/product/app-platforms", extra)
}

async fn handle_product_cloud(State(st): State<Arc<HomeState>>) -> Response {
    let mut extra = Map::new();
    extra.insert(
        "cloudRecommendedMonitors".into(),
        st.catalog.cloud_recommended_monitors.clone(),
    );
    st.render_page("cloud.html.j2", "/product/cloud", extra)
}

async fn handle_tool_mcp_server(State(st): State<Arc<HomeState>>) -> Response {
    let mut extra = Map::new();
    extra.insert(
        "mcpServer".into(),
        rewrite_json_origin(
            &st.catalog.mcp_server.content,
            &st.catalog.home_url,
            &st.config.home_url,
        ),
    );
    st.render_page("mcp-server.html.j2", "/tool/mcp-server", extra)
}

async fn handle_tool_cli(State(st): State<Arc<HomeState>>) -> Response {
    let mut extra = Map::new();
    extra.insert("cli".into(), st.catalog.cli.clone());
    st.render_page("cli.html.j2", "/tool/cli", extra)
}

async fn handle_enterprise_overview(State(st): State<Arc<HomeState>>) -> Response {
    let mut extra = Map::new();
    extra.insert("support".into(), Value::Bool(false));
    extra.insert("footerCards".into(), Value::Bool(true));
    extra.insert("cta".into(), Value::Bool(true));
    extra.insert("blackLogo".into(), Value::Bool(false));
    extra.insert("requestDemoCta".into(), Value::Bool(true));
    extra.insert("reviewsList1".into(), st.catalog.reviews.list1.clone());
    extra.insert("reviewsList2".into(), st.catalog.reviews.list2.clone());
    extra.insert("reviewsList3".into(), st.catalog.reviews.list3.clone());
    st.render_page("enterprise-overview.html.j2", "/enterprise/overview", extra)
}

async fn handle_enterprise_self_hosted(State(st): State<Arc<HomeState>>) -> Response {
    let mut extra = Map::new();
    extra.insert("support".into(), Value::Bool(false));
    extra.insert("footerCards".into(), Value::Bool(true));
    extra.insert("cta".into(), Value::Bool(false));
    extra.insert("blackLogo".into(), Value::Bool(false));
    extra.insert("requestDemoCta".into(), Value::Bool(true));
    extra.insert("selfHosted".into(), st.catalog.self_hosted.clone());
    st.render_page("self-hosted.html.j2", "/enterprise/self-hosted", extra)
}

async fn handle_enterprise_air_gapped(State(st): State<Arc<HomeState>>) -> Response {
    let mut extra = Map::new();
    extra.insert("airGapped".into(), st.catalog.air_gapped.hub.clone());
    st.render_page("air-gapped.html.j2", "/enterprise/air-gapped", extra)
}

async fn handle_enterprise_air_gapped_topic(
    State(st): State<Arc<HomeState>>,
    AxumPath(topic): AxumPath<String>,
) -> Response {
    let Some(raw_content) = st.catalog.air_gapped.topics.get(&topic) else {
        return st.render_not_found();
    };
    let mut extra = Map::new();
    extra.insert("airGappedTopic".into(), parse_raw_json(raw_content));
    st.render_page(
        "air-gapped-topic.html.j2",
        &format!("/enterprise/air-gapped/{topic}"),
        extra,
    )
}

async fn handle_compare_index(State(st): State<Arc<HomeState>>) -> Response {
    let mut extra = Map::new();
    extra.insert("support".into(), Value::Bool(false));
    extra.insert("footerCards".into(), Value::Bool(true));
    extra.insert("cta".into(), Value::Bool(true));
    extra.insert("blackLogo".into(), Value::Bool(false));
    extra.insert("requestDemoCta".into(), Value::Bool(false));
    extra.insert("compareGroups".into(), st.catalog.compare_groups.clone());
    extra.insert("compareCount".into(), json!(st.catalog.compare_slugs.len()));
    st.render_page("compare-index.html.j2", "/compare", extra)
}

async fn handle_compare_product(
    State(st): State<Arc<HomeState>>,
    AxumPath(slug): AxumPath<String>,
) -> Response {
    let Some(raw_locals) = st.catalog.compare_page_locals.get(&slug) else {
        return st.render_not_found();
    };
    let mut extra = Map::new();
    extra.insert("support".into(), Value::Bool(false));
    extra.insert("footerCards".into(), Value::Bool(true));
    extra.insert("cta".into(), Value::Bool(true));
    extra.insert("blackLogo".into(), Value::Bool(false));
    extra.insert("requestDemoCta".into(), Value::Bool(false));
    extra.insert("onlyShowCompareTable".into(), Value::Bool(false));
    // The page's own locals (an object in the catalog) override the defaults above.
    extra.extend(serde_json::from_str::<Map<String, Value>>(raw_locals.get()).unwrap_or_default());
    st.render_page(
        "product-compare.html.j2",
        &format!("/compare/{slug}"),
        extra,
    )
}

async fn handle_integrations_index(State(st): State<Arc<HomeState>>) -> Response {
    let mut extra = Map::new();
    extra.insert(
        "integrations".into(),
        rewrite_json_origin(
            &st.catalog.integrations.index,
            &st.catalog.home_url,
            &st.config.home_url,
        ),
    );
    extra.insert(
        "integrationsScript".into(),
        Value::String(st.static_assets.versioned_path("/js/integrations.js")),
    );
    st.render_page("integrations/index.html.j2", "/integrations", extra)
}

async fn handle_otel_guide(
    State(st): State<Arc<HomeState>>,
    AxumPath(framework): AxumPath<String>,
) -> Response {
    let Some(raw_guide) = st.catalog.integrations.guide_pages.get(&framework) else {
        return st.render_not_found();
    };
    let guide = parse_raw_json(raw_guide);
    let mut extra = Map::new();
    extra.insert(
        "guide".into(),
        rewrite_json_origin(&guide, &st.catalog.home_url, &st.config.home_url),
    );
    extra.insert(
        "integrationsScript".into(),
        Value::String(st.static_assets.versioned_path("/js/integrations.js")),
    );
    st.render_page(
        "integrations/opentelemetry-guide.html.j2",
        &format!("/integrations/opentelemetry/{framework}"),
        extra,
    )
}

// ============================================================================
// AI Discovery & `.well-known/*` Handlers
// ============================================================================

async fn handle_llms_txt(State(st): State<Arc<HomeState>>) -> Response {
    let topics = st.blog.posts_by_topic();
    let txt = st.catalog.llms_txt(&st.config.home_url, &topics);
    ai_text_response(txt, "text/plain; charset=utf-8")
}

async fn handle_llms_full_txt(State(st): State<Arc<HomeState>>) -> Response {
    let topics = st.blog.posts_by_topic();
    let txt = st.catalog.llms_full_txt(&st.config.home_url, &topics);
    ai_text_response(txt, "text/plain; charset=utf-8")
}

async fn handle_well_known_mcp(State(st): State<Arc<HomeState>>) -> Response {
    let manifest = st
        .catalog
        .mcp_manifest(&st.config.home_url, st.config.mcp_oauth_enabled);
    cors_json_response(StatusCode::OK, manifest, 600)
}

async fn handle_well_known_nostr(
    State(st): State<Arc<HomeState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let requested = params.get("name").map(String::as_str);
    let doc = generate_nostr_well_known(&st.config.host, requested);
    cors_json_response(StatusCode::OK, doc, 600)
}

async fn handle_well_known_ms(State(st): State<Arc<HomeState>>) -> Response {
    let doc = generate_microsoft_identity_association(&st.config.host);
    let mut resp = (StatusCode::OK, Json(doc)).into_response();
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=600"),
    );
    resp
}

async fn handle_data_pricing(State(st): State<Arc<HomeState>>) -> Response {
    cors_json_response(
        StatusCode::OK,
        json!({
            "plans": st.catalog.pricing.plans,
            "telemetryIngestPricePerGB": "$0.10",
            "watchedTablePricing": st.catalog.pricing.watched_table_pricing,
            "featureMatrix": st.catalog.pricing.raw,
        }),
        600,
    )
}

async fn handle_data_products(State(st): State<Arc<HomeState>>) -> Response {
    let data = rewrite_json_origin(
        &st.catalog.products_json,
        &st.catalog.home_url,
        &st.config.home_url,
    );
    cors_json_response(StatusCode::OK, data, 600)
}

async fn handle_data_reviews(State(st): State<Arc<HomeState>>) -> Response {
    cors_json_response(
        StatusCode::OK,
        json!({ "reviews": st.catalog.reviews.all }),
        600,
    )
}

async fn handle_data_claims(State(st): State<Arc<HomeState>>) -> Response {
    cors_json_response(
        StatusCode::OK,
        json!({
            "statuses": st.catalog.claims.statuses,
            "claims": st.catalog.claims.claims,
        }),
        600,
    )
}

async fn handle_data_compare_index(State(st): State<Arc<HomeState>>) -> Response {
    let data = rewrite_json_origin(
        &st.catalog.compare_index_json,
        &st.catalog.home_url,
        &st.config.home_url,
    );
    cors_json_response(StatusCode::OK, data, 600)
}

async fn handle_data_compare_product(
    State(st): State<Arc<HomeState>>,
    AxumPath(slug): AxumPath<String>,
) -> Response {
    match st.catalog.compare_products.get(&slug) {
        Some(raw_product) => cors_json_response(StatusCode::OK, parse_raw_json(raw_product), 600),
        None => {
            let mut resp = (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "Comparison not found" })),
            )
                .into_response();
            resp.headers_mut().insert(
                header::ACCESS_CONTROL_ALLOW_ORIGIN,
                HeaderValue::from_static("*"),
            );
            resp
        }
    }
}

// ============================================================================
// Sitemaps, RSS, IndexNow, Robots Handlers
// ============================================================================

async fn handle_sitemap_index(State(st): State<Arc<HomeState>>) -> Response {
    let xml = st.feeds.sitemap_index_xml(&st.config.home_url, &st.blog);
    xml_response(xml, "text/xml", false)
}

async fn handle_sitemap_pages(State(st): State<Arc<HomeState>>) -> Response {
    let xml = st.feeds.pages_sitemap_xml(&st.config.home_url);
    xml_response(xml, "text/xml", false)
}

async fn handle_sitemap_compare(State(st): State<Arc<HomeState>>) -> Response {
    let xml = st.feeds.compare_sitemap_xml(&st.config.home_url);
    xml_response(xml, "text/xml", false)
}

async fn handle_sitemap_integrations(State(st): State<Arc<HomeState>>) -> Response {
    let xml = st.feeds.integrations_sitemap_xml(&st.config.home_url);
    xml_response(xml, "text/xml", false)
}

async fn handle_blog_main_rss(State(st): State<Arc<HomeState>>) -> Response {
    let xml = st.feeds.main_rss_xml(&st.config.home_url, &st.blog);
    xml_response(xml, "application/rss+xml; charset=utf-8", false)
}

async fn handle_indexnow_key() -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        INDEXNOW_KEY,
    )
        .into_response()
}

async fn handle_robots_txt(State(st): State<Arc<HomeState>>) -> Response {
    let body = generate_robots_txt(&st.config.host, &st.config.home_url);
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=300"),
        ],
        body,
    )
        .into_response()
}

// ============================================================================
// Blog Route Handlers (`API/BlogAPI.ts`)
// ============================================================================

async fn handle_blog_post_redirect(AxumPath(file): AxumPath<String>, uri: Uri) -> Response {
    let encoded = crate::templates::encode_uri_component(&file);
    redirect_preserving_query(
        &uri,
        &format!("/blog/post/{encoded}/view"),
        StatusCode::MOVED_PERMANENTLY,
    )
}

async fn handle_blog_post_view(
    State(st): State<Arc<HomeState>>,
    AxumPath(file): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let Some(post) = st.blog.get_blog_post(&file) else {
        return st.render_not_found();
    };
    if client_prefers_markdown(accept_header(&headers).as_deref()) {
        return blog_post_markdown_response(&post, "private, max-age=600", true);
    }
    let related = st.blog.related_posts(&file);
    let mut extra = Map::new();
    extra.insert("support".into(), Value::Bool(false));
    extra.insert("footerCards".into(), Value::Bool(true));
    extra.insert("cta".into(), Value::Bool(true));
    extra.insert("blackLogo".into(), Value::Bool(false));
    extra.insert("requestDemoCta".into(), Value::Bool(false));
    extra.insert("blogPost".into(), serialize_for_template(&post));
    extra.insert("relatedPosts".into(), serialize_for_template(&related));
    extra.insert("seo".into(), json!({ "fullCanonicalUrl": post.blog_url }));
    let mut resp = st.render_page(
        "Blog/Post.html.j2",
        &format!("/blog/post/{file}/view"),
        extra,
    );
    resp.headers_mut()
        .insert(header::VARY, HeaderValue::from_static("Accept"));
    resp
}

async fn handle_blog_post_markdown(
    State(st): State<Arc<HomeState>>,
    AxumPath(file): AxumPath<String>,
) -> Response {
    let Some(post) = st.blog.get_blog_post(&file) else {
        return (
            StatusCode::NOT_FOUND,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            "Blog post not found.",
        )
            .into_response();
    };
    blog_post_markdown_response(&post, "public, max-age=600", false)
}

fn blog_post_markdown_response(
    post: &BlogPost,
    cache_control: &str,
    vary_accept: bool,
) -> Response {
    let md = render_blog_post_markdown(post);
    // As BlogAPI.ts writes it, through encodeURI: every character a header can carry.
    let canonical_link = format!("<{}>; rel=\"canonical\"", encode_uri(&post.blog_url));
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/markdown; charset=utf-8"),
            (header::CACHE_CONTROL, cache_control),
            (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
            (header::LINK, canonical_link.as_str()),
        ],
        vary_accept.then_some([(header::VARY, "Accept")]),
        md,
    )
        .into_response()
}

async fn handle_blog_validation_summary(
    State(st): State<Arc<HomeState>>,
    AxumPath(file): AxumPath<String>,
) -> Response {
    match st.blog.get_validation_summary_html(&file) {
        Some(html) => (StatusCode::OK, Html(html)).into_response(),
        None => st.render_not_found(),
    }
}

async fn handle_blog_post_asset(
    State(st): State<Arc<HomeState>>,
    AxumPath((post_name, file_name)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> Response {
    st.blog
        .resolve_post_asset(&post_name, &file_name)
        .and_then(|path| {
            let mime = content_type_for_path(&path);
            let mut resp =
                serve_precompressed_file(&path, mime, "public, max-age=86400", &headers)?;
            resp.headers_mut().insert(
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static("sandbox; default-src 'none'"),
            );
            resp.headers_mut().insert(
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            );
            let is_non_raster = path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("svg") || ext.eq_ignore_ascii_case("pdf")
                });
            if is_non_raster {
                resp.headers_mut().insert(
                    header::CONTENT_DISPOSITION,
                    HeaderValue::from_static("attachment"),
                );
            }
            Some(resp)
        })
        .unwrap_or_else(|| st.render_not_found())
}

/// A 301 to `dest`, a path built from a slug and the request's own query.
fn moved_permanently(dest: &str) -> Response {
    (StatusCode::MOVED_PERMANENTLY, [(header::LOCATION, dest)]).into_response()
}

async fn handle_blog_list(State(st): State<Arc<HomeState>>, uri: Uri) -> Response {
    let all_posts = st.blog.post_list(None);
    let (page, total_pages) = match resolve_blog_page_request(uri.query(), all_posts.len(), true) {
        BlogPageRequest::NotFound => return st.render_not_found(),
        BlogPageRequest::Redirect { page } => {
            let dest = blog_pagination_redirect_path("/blog", page, uri.query());
            return moved_permanently(&dest);
        }
        BlogPageRequest::Page { page, total_pages } => (page, total_pages),
    };

    let page_posts = blog_page_slice(&all_posts, page);
    let all_tags = st.blog.featured_tags();
    let base_url = st.config.home_url.trim_end_matches('/');

    let mut extra = Map::new();
    extra.insert("support".into(), Value::Bool(false));
    extra.insert("footerCards".into(), Value::Bool(true));
    extra.insert("cta".into(), Value::Bool(true));
    extra.insert("blackLogo".into(), Value::Bool(false));
    extra.insert("requestDemoCta".into(), Value::Bool(false));
    extra.insert("blogPosts".into(), serialize_for_template(&page_posts));
    extra.insert("page".into(), json!(page));
    extra.insert("pageSize".into(), json!(BLOG_PAGE_SIZE));
    extra.insert("totalPages".into(), json!(total_pages));
    extra.insert("totalPosts".into(), json!(all_posts.len()));
    extra.insert("allTags".into(), serialize_for_template(&all_tags));
    extra.insert("__blog_base_path".into(), Value::String("/blog".into()));
    extra.insert(
        "seo".into(),
        json!({ "fullCanonicalUrl": format!("{base_url}{}", blog_page_path("/blog", page)) }),
    );
    st.render_page("Blog/List.html.j2", "/blog", extra)
}

/// A tag's feed or page: Node's `/blog/tag/:tagSlug/rss.xml`, `/blog/tag/:tagSlug` and
/// `/blog/tag/*` (the old links of a tag with a slash in it), which all come here once a
/// request is written as its route (`routing.rs`) and each answers as this does.
async fn handle_blog_tag_wildcard(
    State(st): State<Arc<HomeState>>,
    AxumPath(rest): AxumPath<String>,
    uri: Uri,
) -> Response {
    match rest.strip_suffix("/rss.xml") {
        Some(tag) => serve_tag_feed(&st, tag, &uri),
        None => serve_tag_page(&st, &rest, &uri),
    }
}

fn serve_tag_feed(st: &HomeState, text: &str, uri: &Uri) -> Response {
    let Some((tag, is_exact)) = st.blog.find_tag(text) else {
        return (
            StatusCode::NOT_FOUND,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            "Blog tag not found.",
        )
            .into_response();
    };
    if !is_exact {
        return redirect_preserving_query(
            uri,
            &blog_tag_feed_path(&tag.slug),
            StatusCode::MOVED_PERMANENTLY,
        );
    }
    let xml = st.feeds.tag_rss_xml(&st.config.home_url, &st.blog, &tag);
    xml_response(xml, "application/rss+xml; charset=utf-8", true)
}

fn serve_tag_page(st: &HomeState, text: &str, uri: &Uri) -> Response {
    let Some((tag, is_exact)) = st.blog.find_tag(text) else {
        return st.render_not_found();
    };
    let base_path = blog_tag_page_path(&tag.slug);
    let all_posts = st.blog.post_list(Some(&tag.slug));

    let (page, total_pages) = match resolve_blog_page_request(uri.query(), all_posts.len(), false) {
        BlogPageRequest::NotFound => return st.render_not_found(),
        BlogPageRequest::Redirect { page } => {
            let dest = blog_pagination_redirect_path(&base_path, page, uri.query());
            return moved_permanently(&dest);
        }
        BlogPageRequest::Page { page, total_pages } => {
            if !is_exact {
                let dest = blog_pagination_redirect_path(&base_path, page, uri.query());
                return moved_permanently(&dest);
            }
            (page, total_pages)
        }
    };

    let page_posts = blog_page_slice(&all_posts, page);
    let all_tags = st.blog.featured_tags();
    let base_url = st.config.home_url.trim_end_matches('/');

    let mut extra = Map::new();
    extra.insert("support".into(), Value::Bool(false));
    extra.insert("footerCards".into(), Value::Bool(true));
    extra.insert("cta".into(), Value::Bool(true));
    extra.insert("blackLogo".into(), Value::Bool(false));
    extra.insert("requestDemoCta".into(), Value::Bool(false));
    extra.insert("blogPosts".into(), serialize_for_template(&page_posts));
    extra.insert("tagName".into(), Value::String(tag.name.clone()));
    extra.insert(
        "tagFeedPath".into(),
        Value::String(blog_tag_feed_path(&tag.slug)),
    );
    extra.insert("allTags".into(), serialize_for_template(&all_tags));
    extra.insert("page".into(), json!(page));
    extra.insert("pageSize".into(), json!(BLOG_PAGE_SIZE));
    extra.insert("totalPages".into(), json!(total_pages));
    extra.insert("totalPosts".into(), json!(all_posts.len()));
    extra.insert("__blog_base_path".into(), Value::String(base_path.clone()));
    extra.insert(
        "seo".into(),
        json!({ "fullCanonicalUrl": format!("{base_url}{}", blog_page_path(&base_path, page)) }),
    );
    st.render_page("Blog/ListByTag.html.j2", &base_path, extra)
}

// ============================================================================
// Fallback Handler: dynamic assets, sitemaps, static, legacy 301, 404
// ============================================================================

async fn handle_fallback(
    State(st): State<Arc<HomeState>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let path = uri.path();

    // 1. Compiled Tailwind CSS (`/css/tailwind.<12-hex>.css`)
    if (method == Method::GET || method == Method::HEAD) && is_tailwind_route_path(path) {
        if let Some(ref sheet) = st.tailwind {
            if let Some(resp) = serve_tailwind_stylesheet(sheet, path, &headers) {
                return resp;
            }
        }
    }

    // 2. Product Icon SVG Sprite (`/img/product-icons.<12-hex>.svg`)
    if (method == Method::GET || method == Method::HEAD) && is_product_icon_sprite_path(path) {
        if let Some(ref sprite) = st.icon_sprite {
            return serve_product_icon_sprite(sprite, path);
        }
    }

    // 3. Retired `/sitemap-tags-<n>.xml` -> 410 Gone
    if sitemap_page(path, "/sitemap-tags-").is_some() {
        return (
            StatusCode::GONE,
            [
                (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
                (header::HeaderName::from_static("x-robots-tag"), "noindex"),
            ],
            "This sitemap has been retired.",
        )
            .into_response();
    }

    // 4. Paginated `/sitemap-blog-<n>.xml`: the page as Node's `parseInt` read it.
    if let Some(page) = sitemap_page(path, "/sitemap-blog-") {
        let page = js::parse_int(&percent_decode_str(page).decode_utf8_lossy());
        if page.is_nan() || page < 1.0 {
            return (StatusCode::NOT_FOUND, Html("Invalid sitemap page")).into_response();
        }
        // `as` saturates: a page past the last has no sitemap.
        let page = page as usize;
        return match st
            .feeds
            .blog_sitemap_xml(&st.config.home_url, &st.blog, page)
        {
            Some(xml) => xml_response(xml, "text/xml", false),
            None => (StatusCode::NOT_FOUND, Html("Sitemap page not found")).into_response(),
        };
    }

    // 5. Static files under `packages/Home/Static`
    if method == Method::GET || method == Method::HEAD {
        let ver_query = uri
            .query()
            .and_then(|q| q.split('&').find_map(|pair| pair.strip_prefix("v=")));
        if let Ok(decoded_path) = percent_decode_str(path).decode_utf8() {
            if let Some(resp) = st
                .static_assets
                .try_serve(&decoded_path, ver_query, &headers)
            {
                return resp;
            }
        }
    }

    // 6. Retired legacy URLs -> 301 preserving query string
    if method == Method::GET || method == Method::HEAD {
        if let Some(target) = legacy_redirect_target(path) {
            return redirect_preserving_query(&uri, target, StatusCode::MOVED_PERMANENTLY);
        }
    }

    // 7. 404 Not Found HTML page
    st.render_not_found()
}

/// The page of a `{prefix}:page.xml` sitemap's path, as Express's route reads it: the
/// text before its last `.xml`, at least a character and no slash.
fn sitemap_page<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    path.strip_prefix(prefix)?
        .strip_suffix(".xml")
        .filter(|page| !page.is_empty() && !page.contains('/'))
}

/// Answers a request Node's server answered with its route for the pages' Markdown copies
/// (`/^\/.+\.md$/`), whatever route after that one it would reach here: with the copy of
/// the page at its path without `.md`.
async fn markdown_copy_middleware(
    State(st): State<Arc<HomeState>>,
    request: AxumRequest,
    next: Next,
) -> Response {
    let path = request.uri().path();
    match path.strip_suffix(".md") {
        Some(page_path) if request.extensions().get::<MarkdownCopy>().is_some() => {
            serve_markdown_variant(&st, page_path)
        }
        _ => next.run(request).await,
    }
}

fn serve_markdown_variant(st: &HomeState, page_path: &str) -> Response {
    if let Some(md) =
        st.catalog
            .markdown_for_page(page_path, &st.config.home_url, &st.reseller.inbox)
    {
        let mut resp = ai_text_response(md, "text/markdown; charset=utf-8");
        resp.headers_mut()
            .insert("x-robots-tag", HeaderValue::from_static("noindex"));
        return resp;
    }
    (
        StatusCode::NOT_FOUND,
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::HeaderName::from_static("x-robots-tag"), "noindex"),
        ],
        "No markdown variant for this page. See /llms.txt for available content.",
    )
        .into_response()
}

fn ai_text_response(body: String, content_type: &'static str) -> Response {
    let mut resp = (StatusCode::OK, [(header::CONTENT_TYPE, content_type)], body).into_response();
    apply_public_cors_headers(resp.headers_mut(), 600);
    resp
}

fn cors_json_response(status: StatusCode, payload: Value, max_age_secs: u64) -> Response {
    let mut resp = (status, Json(payload)).into_response();
    apply_public_cors_headers(resp.headers_mut(), max_age_secs);
    resp
}

fn xml_response(xml: String, content_type: &'static str, noindex: bool) -> Response {
    let mut resp = (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "public, max-age=600"),
        ],
        xml,
    )
        .into_response();
    if noindex {
        resp.headers_mut()
            .insert("x-robots-tag", HeaderValue::from_static("noindex"));
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reseller::ResellerMailSender;
    use crate::test_support::git_command;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use ou_runtime::app_metrics::http;
    use tempfile::tempdir;
    use tower::ServiceExt;

    async fn get_text(
        app: &Router,
        uri: &str,
    ) -> Result<(StatusCode, HeaderMap, String), Box<dyn std::error::Error>> {
        let resp = app
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty())?)
            .await?;
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = resp.into_body().collect().await?.to_bytes();
        Ok((
            status,
            headers,
            String::from_utf8_lossy(&bytes).into_owned(),
        ))
    }

    #[tokio::test]
    async fn every_marketing_product_solution_industry_legal_compare_and_otel_route_renders_200_html(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let static_dir = dir.path().join("Static");
        let tailwind_dir = dir.path().join("tailwind");
        let blog_dir = dir.path().join("blog");
        std::fs::create_dir_all(static_dir.join("js"))?;
        std::fs::create_dir_all(&tailwind_dir)?;
        std::fs::create_dir_all(blog_dir.join("posts/2026-10-01-otel-rust"))?;
        std::fs::write(static_dir.join("js/nav.js"), "console.log('ok');")?;
        let tw_name = crate::assets::tailwind_stylesheet_file_name("body{margin:0}");
        std::fs::write(tailwind_dir.join(&tw_name), "body{margin:0}")?;
        let vendor_dir = dir.path().join("Vendor");
        let brand_dir = dir.path().join("Brand");
        let mermaid_dir = dir.path().join("mermaid-browser");
        std::fs::create_dir_all(&vendor_dir)?;
        std::fs::create_dir_all(&brand_dir)?;
        std::fs::create_dir_all(mermaid_dir.join("chunks"))?;
        std::fs::write(vendor_dir.join("vendor.css"), "body{}")?;
        std::fs::write(brand_dir.join("oneuptime-logo.svg"), "<svg/>")?;
        std::fs::write(mermaid_dir.join("mermaid.mjs"), "export default {};")?;
        let install_sh = dir.path().join("Install.sh");
        let quickstart = dir.path().join("compose.quickstart.yml");
        let seccomp = dir.path().join("compose.quickstart.seccomp.json");
        std::fs::write(&install_sh, "#!/bin/sh\necho ok\n")?;
        std::fs::write(&quickstart, "services: {}\n")?;
        std::fs::write(&seccomp, "{}\n")?;

        let blogs_json = serde_json::to_string(&json!([{
            "post": "2026-10-01-otel-rust",
            "title": "Rust OpenTelemetry Guide",
            "description": "Fast tracing",
            "tags": ["Rust", "CI/CD"],
            "authorGitHubUsername": "alice"
        }]))?;
        std::fs::write(blog_dir.join("Blogs.json"), blogs_json)?;
        std::fs::write(
            blog_dir.join("posts/2026-10-01-otel-rust/README.md"),
            "# Rust OpenTelemetry Guide\n\nTracing works great.\n",
        )?;
        std::fs::write(
            blog_dir.join("posts/2026-10-01-otel-rust/validation-summary.md"),
            "## Validated\nAll checks passed.\n",
        )?;
        std::fs::write(blog_dir.join("posts/2026-10-01-otel-rust/hero.png"), b"PNG")?;

        let ok_mail: ResellerMailSender = Arc::new(|_| Box::pin(async { Ok(()) }));
        let reseller = ResellerInquiryService::with_sender(
            "sales@oneuptime.com".into(),
            Some("https://oneuptime.com".into()),
            5,
            20,
            60_000,
            None,
            ok_mail,
        )?;
        let cfg = HomeServerConfig {
            host: "oneuptime.com".into(),
            home_url: "https://oneuptime.com".into(),
            static_dir: Some(static_dir),
            tailwind_dir: Some(tailwind_dir),
            blog_root: blog_dir,
            install_script_path: Some(install_sh),
            compose_quickstart_path: Some(quickstart),
            compose_seccomp_path: Some(seccomp),
            vendor_assets_dir: Some(vendor_dir),
            brand_assets_dir: Some(brand_dir),
            mermaid_assets_dir: Some(mermaid_dir),
            ..HomeServerConfig::default()
        };
        let state = HomeState::with_overrides(cfg, BookStore::new_http(), reseller)?;
        let sprite_href = state
            .icon_sprite
            .as_ref()
            .ok_or("expected icon sprite")?
            .href
            .clone();
        let tw_href = state
            .tailwind
            .as_ref()
            .ok_or("expected tailwind")?
            .href
            .clone();

        let runtime = RuntimeState::new("home", "OneUptime", "18.7.0", "test");
        runtime.gate().open();
        let app = build_home_router(state.clone(), runtime);

        // 1. Core + data-backed + enterprise + hub pages
        for route in [
            "/",
            "/support",
            "/books",
            "/oss-friends",
            "/pricing",
            "/enterprise/demo",
            "/resellers",
            "/about",
            "/trust",
            "/product/databases",
            "/product/queues",
            "/product/app-platforms",
            "/product/cloud",
            "/tool/mcp-server",
            "/tool/cli",
            "/enterprise/overview",
            "/enterprise/self-hosted",
            "/enterprise/air-gapped",
            "/compare",
            "/integrations",
            "/blog",
            "/blog/tag/ci-cd",
            "/blog/post/2026-10-01-otel-rust/view",
        ] {
            let (status, _, body) = get_text(&app, route).await?;
            assert_eq!(status, StatusCode::OK, "core route {route}");
            assert!(
                body.contains("<html") || body.contains("<!DOCTYPE") || body.contains("<!doctype"),
                "core route {route} missing HTML"
            );
        }

        // 2. All 37 simple product pages + 8 solutions + 6 industries
        for &(route, _) in SIMPLE_PRODUCT_ROUTES
            .iter()
            .chain(SOLUTION_ROUTES.iter())
            .chain(INDUSTRY_ROUTES.iter())
        {
            let (status, _, _) = get_text(&app, route).await?;
            assert_eq!(status, StatusCode::OK, "product/solution/industry {route}");
        }

        // 3. All 29 legal pages
        for &section in LEGAL_SECTIONS {
            let route = format!("/legal/{section}");
            let (status, _, _) = get_text(&app, &route).await?;
            assert_eq!(status, StatusCode::OK, "legal {route}");
        }

        // 4. All 12 air-gapped topic pages
        for topic in home_catalog().air_gapped.topics.keys() {
            let route = format!("/enterprise/air-gapped/{topic}");
            let (status, _, _) = get_text(&app, &route).await?;
            assert_eq!(status, StatusCode::OK, "air-gapped {route}");
        }

        // 5. All 29 product comparison pages
        for slug in &home_catalog().compare_slugs {
            let route = format!("/compare/{slug}");
            let (status, _, _) = get_text(&app, &route).await?;
            assert_eq!(status, StatusCode::OK, "compare {route}");
        }

        // 6. All 43 OpenTelemetry framework guides
        for slug in &home_catalog().integrations.guide_slugs {
            let route = format!("/integrations/opentelemetry/{slug}");
            let (status, _, _) = get_text(&app, &route).await?;
            assert_eq!(status, StatusCode::OK, "otel guide {route}");
        }

        // 7. AI discovery, JSON data, `.well-known/*`, sitemaps, RSS, IndexNow, robots, assets, installers
        for route in [
            "/llms.txt",
            "/llms-full.txt",
            "/.well-known/mcp.json",
            "/.well-known/nostr.json?name=_",
            "/.well-known/microsoft-identity-association.json",
            "/.well-known/microsoft-identity-association",
            "/data/pricing.json",
            "/data/products.json",
            "/data/reviews.json",
            "/data/claims.json",
            "/data/compare.json",
            "/data/compare/datadog",
            "/pricing.md",
            "/compare/datadog.md",
            "/sitemap.xml",
            "/sitemap-pages.xml",
            "/sitemap-compare.xml",
            "/sitemap-integrations.xml",
            "/sitemap-blog-1.xml",
            "/blog/rss.xml",
            "/blog/tag/ci-cd/rss.xml",
            "/blog/post/2026-10-01-otel-rust/markdown",
            "/blog/post/2026-10-01-otel-rust/validation-summary",
            "/blog/post/2026-10-01-otel-rust/hero.png",
            INDEXNOW_KEY_PATH,
            "/robots.txt",
            "/install.sh",
            "/compose.quickstart.yml",
            "/compose.quickstart.seccomp.json",
            "/js/nav.js",
            &sprite_href,
            &tw_href,
            "/status",
        ] {
            let (status, _, _) = get_text(&app, route).await?;
            assert_eq!(status, StatusCode::OK, "endpoint {route} failed");
        }

        // 8. Blog Accept: text/markdown negotiation on /view
        let md_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/blog/post/2026-10-01-otel-rust/view")
                    .header(header::ACCEPT, "text/markdown, text/html;q=0.5")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(md_resp.status(), StatusCode::OK);
        assert_eq!(
            md_resp
                .headers()
                .get(header::VARY)
                .and_then(|v| v.to_str().ok()),
            Some("Accept")
        );
        let md_ct = md_resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(md_ct.starts_with("text/markdown"));

        // 9. Redirects (explicit 301, legacy 301, blog post 301, tag alias 301, infra-agent 302)
        for (from, expected_status, expected_loc) in [
            (
                "/demo?utm=1",
                StatusCode::MOVED_PERMANENTLY,
                "/enterprise/demo?utm=1",
            ),
            (
                "/files/soc-3.pdf?a=1",
                StatusCode::MOVED_PERMANENTLY,
                "/legal/soc-3?a=1",
            ),
            (
                "/blog/post/2026-10-01-otel-rust",
                StatusCode::MOVED_PERMANENTLY,
                "/blog/post/2026-10-01-otel-rust/view",
            ),
            (
                "/blog/post/what's-new-(beta)!",
                StatusCode::MOVED_PERMANENTLY,
                "/blog/post/what's-new-(beta)!/view",
            ),
            (
                "/blog/tag/ci/cd",
                StatusCode::MOVED_PERMANENTLY,
                "/blog/tag/ci-cd",
            ),
            (
                "/blog/tag/ci/cd/rss.xml",
                StatusCode::MOVED_PERMANENTLY,
                "/blog/tag/ci-cd/rss.xml",
            ),
            (
                "/infrastructure-agent/install.sh",
                StatusCode::FOUND,
                "/docs/static/scripts/infrastructure-agent/install.sh",
            ),
        ] {
            let (status, hdrs, _) = get_text(&app, from).await?;
            assert_eq!(status, expected_status, "redirect {from}");
            assert_eq!(
                hdrs.get(header::LOCATION).and_then(|v| v.to_str().ok()),
                Some(expected_loc)
            );
        }

        // 10. 410 Gone retired tag sitemap & 404s
        let (gone_status, _, _) = get_text(&app, "/sitemap-tags-1.xml").await?;
        assert_eq!(gone_status, StatusCode::GONE);

        for not_found in [
            "/does-not-exist",
            "/oneuptime-assets",
            "/oneuptime-assets/missing.js",
            "/oneuptime-assets/mermaid/forbidden.js",
            "/compare/no-such-tool",
            "/integrations/opentelemetry/no-such-framework",
            "/enterprise/air-gapped/no-such-topic",
            "/data/compare/no-such-tool",
            "/no-such-page.md",
            "/sitemap-blog-99.xml",
            "/blog/post/missing/view",
            "/blog/post/missing/markdown",
            "/blog/post/missing/validation-summary",
            "/blog/tag/no-such-tag",
            "/blog/tag/no-such-tag/rss.xml",
        ] {
            let (status, _, _) = get_text(&app, not_found).await?;
            assert_eq!(
                status,
                StatusCode::NOT_FOUND,
                "expected 404 for {not_found}"
            );
        }

        // 11. POST /resellers/contact end-to-end (trusted rightmost X-Forwarded-For)
        for ip_val in [
            "198.51.100.10",
            "203.0.113.1, 198.51.100.11",
            "198.51.100.12",
        ] {
            let post_resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(Method::POST)
                        .uri(RESELLER_INQUIRY_PATH)
                        .header(header::CONTENT_TYPE, "application/json")
                        .header(header::ORIGIN, "https://oneuptime.com")
                        .header("x-forwarded-for", ip_val)
                        .body(Body::from(serde_json::to_vec(&json!({
                            "name": "Jane",
                            "email": "jane@acme.com",
                            "company": "Acme",
                            "regions": "EU"
                        }))?))?,
                )
                .await?;
            assert_eq!(post_resp.status(), StatusCode::OK);
        }

        // 12. Markdown routes under parameterized handlers, pagination redirects/404s, books 404, 500 error page
        for (route, expected_status) in [
            ("/enterprise/air-gapped/kubernetes.md", StatusCode::OK),
            ("/integrations/opentelemetry/express.md", StatusCode::OK),
            ("/blog?page=1", StatusCode::MOVED_PERMANENTLY),
            ("/blog?page=abc", StatusCode::NOT_FOUND),
            ("/blog/tag/ci-cd?page=1", StatusCode::MOVED_PERMANENTLY),
            ("/blog/tag/ci-cd?page=abc", StatusCode::NOT_FOUND),
            ("/sitemap-blog-abc.xml", StatusCode::NOT_FOUND),
            ("/sitemap-blog-0.xml", StatusCode::NOT_FOUND),
            ("/books/unknown-slug/content.json", StatusCode::NOT_FOUND),
            (
                "/blog/post/2026-10-01-otel-rust/missing.png",
                StatusCode::NOT_FOUND,
            ),
        ] {
            let (st, _, _) = get_text(&app, route).await?;
            assert_eq!(st, expected_status, "route {route}");
        }

        // 13. Shared `/oneuptime-assets/*` vendor, brand, and mermaid routes
        for asset_route in [
            "/oneuptime-assets/vendor.css",
            "/oneuptime-assets/brand/oneuptime-logo.svg",
            "/oneuptime-assets/mermaid/mermaid.mjs",
        ] {
            let (st, _, _) = get_text(&app, asset_route).await?;
            assert_eq!(st, StatusCode::OK, "vendor asset route {asset_route}");
        }

        let err_state = HomeState::new(HomeServerConfig::default())?;
        assert_eq!(
            err_state.render_server_error().status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(
            err_state
                .render_page("missing-template.html.j2", "/bad", Map::new())
                .status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        let err_rt = RuntimeState::new("home", "OneUptime", "18.7.0", "err");
        err_rt.gate().open();
        let err_app = build_home_router(err_state, err_rt);
        assert_eq!(
            get_text(&err_app, "/install.sh").await?.0,
            StatusCode::NOT_FOUND
        );
        Ok(())
    }

    #[tokio::test]
    async fn rust_minijinja_matches_node_ejs_golden_html_parity_across_14_core_routes(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use flate2::read::GzDecoder;
        use std::io::Read;

        const GOLDEN_GZ: &[u8] = include_bytes!("../fixtures/golden_home_parity.json.gz");
        let mut dec = GzDecoder::new(GOLDEN_GZ);
        let mut raw = String::new();
        dec.read_to_string(&mut raw)?;
        let golden: Value = serde_json::from_str(&raw)?;
        let snapshots = golden["snapshots"].as_array().ok_or("missing snapshots")?;
        assert_eq!(snapshots.len(), 14);

        let state = HomeState::new(HomeServerConfig::default())?;
        let runtime = RuntimeState::new("home", "OneUptime", "18.7.0", "parity");
        runtime.gate().open();
        let app = build_home_router(state.clone(), runtime);

        fn extract_between(html: &str, open_tag: &str, close_tag: &str) -> Option<String> {
            let lower = html.to_ascii_lowercase();
            let start = lower.find(open_tag)?;
            let gt = lower[start..].find('>')? + start;
            let end = lower[gt + 1..].find(close_tag)? + gt + 1;
            let inner = &html[gt + 1..end];
            let mut stripped = String::new();
            let mut in_tag = false;
            for ch in inner.chars() {
                match ch {
                    '<' => {
                        in_tag = true;
                        stripped.push(' ');
                    }
                    '>' => in_tag = false,
                    _ if !in_tag => stripped.push(ch),
                    _ => {}
                }
            }
            let decoded = stripped
                .replace("&amp;", "&")
                .replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&quot;", "\"")
                .replace("&#39;", "'")
                .replace("&#x27;", "'")
                .replace("&#x2f;", "/")
                .replace("&nbsp;", " ");
            Some(decoded.split_whitespace().collect::<Vec<_>>().join(" "))
        }

        for snap in snapshots {
            let route = snap["route"].as_str().ok_or("missing route")?;
            let (status, _, html) = get_text(&app, route).await?;
            assert_eq!(status, StatusCode::OK, "parity route {route}");

            let expected_title = snap["title"].as_str().ok_or("missing title")?;
            let actual_title = extract_between(&html, "<title", "</title>");
            assert_eq!(
                actual_title.as_deref(),
                Some(expected_title),
                "title mismatch on {route}"
            );
            let expected_canonical = snap["canonical"].as_str().ok_or("missing canonical")?;
            assert!(
                html.contains(expected_canonical),
                "missing canonical {expected_canonical} on {route}"
            );
            let expected_h1 = snap["h1"].as_str().ok_or("missing h1")?;
            let actual_h1 = extract_between(&html, "<h1", "</h1>");
            assert_eq!(
                actual_h1.as_deref(),
                Some(expected_h1),
                "h1 mismatch on {route}"
            );
            let expects_json_ld = snap["hasJsonLd"].as_bool().ok_or("missing hasJsonLd")?;
            assert!(
                !expects_json_ld || html.contains("application/ld+json"),
                "missing JSON-LD on {route}"
            );
            let min_bytes = snap["minBytes"].as_u64().unwrap_or(0) as usize;
            assert!(
                html.len() >= min_bytes,
                "rendered HTML too short on {route}: {} < {min_bytes}",
                html.len()
            );
        }

        // Exercise render_error_page fallback, template_err_to_string, blank client-IP headers, and fallback misses
        assert!(
            !template_err_to_string(crate::templates::custom_template_error("x", "e")).is_empty()
        );
        assert_eq!(
            state
                .render_error_page(
                    "missing.html.j2",
                    "/500",
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "<h1>Err</h1>",
                )
                .status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        let mut blank_hdrs = HeaderMap::new();
        blank_hdrs.insert("cf-connecting-ip", HeaderValue::from_static("   "));
        blank_hdrs.insert("x-forwarded-for", HeaderValue::from_static(" , "));
        assert_eq!(extract_client_ip(&blank_hdrs, None, 1), None);

        for miss in [
            "/css/tailwind.1234567890ab.css",
            "/sitemap-tags-foo.txt",
            "/sitemap-blog-foo.txt",
            "/blog/post/2026-10-01-otel-rust/no-such-asset.png",
        ] {
            let (st, _, _) = get_text(&app, miss).await?;
            assert_eq!(st, StatusCode::NOT_FOUND, "expected 404 for {miss}");
        }
        let post_404 = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/unknown-post-fallback")
                    .body(axum::body::Body::empty())?,
            )
            .await?;
        assert_eq!(post_404.status(), StatusCode::NOT_FOUND);

        Ok(())
    }

    #[tokio::test]
    async fn client_ip_spoofing_protection_security_headers_and_body_limits(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. CF-Connecting-IP and leftmost X-Forwarded-For cannot spoof the client IP
        let mut spoofed = HeaderMap::new();
        spoofed.insert("cf-connecting-ip", HeaderValue::from_static("1.2.3.4"));
        spoofed.insert(
            "x-forwarded-for",
            HeaderValue::from_static("5.6.7.8, 198.51.100.42"),
        );
        assert_eq!(
            extract_client_ip(&spoofed, None, 1),
            Some("198.51.100.42".to_string())
        );

        // Multi-hop (TRUSTED_PROXY_HOPS=2) picks second from right
        let mut two_hop = HeaderMap::new();
        two_hop.append(
            "x-forwarded-for",
            HeaderValue::from_static("1.2.3.4, 203.0.113.7"),
        );
        two_hop.append("x-forwarded-for", HeaderValue::from_static("10.0.0.5"));
        assert_eq!(
            extract_client_ip(&two_hop, None, 2),
            Some("203.0.113.7".to_string())
        );

        // Unparseable entry at trusted hop fails closed (never shifts left to attacker value)
        let mut poison = HeaderMap::new();
        poison.insert(
            "x-forwarded-for",
            HeaderValue::from_static("203.0.113.9, unknown"),
        );
        assert_eq!(extract_client_ip(&poison, None, 1), None);

        // TRUSTED_PROXY_HOPS=0 ignores headers and uses transport peer IP
        let peer: IpAddr = "192.0.2.55".parse()?;
        assert_eq!(
            extract_client_ip(&spoofed, Some(peer), 0),
            Some("192.0.2.55".to_string())
        );

        // IPv4-mapped IPv6 and bracketed IPv6+port normalize cleanly
        assert_eq!(
            normalize_ip_candidate("::ffff:203.0.113.7"),
            Some("203.0.113.7".to_string())
        );
        assert_eq!(
            normalize_ip_candidate("[2001:db8::1]:443"),
            Some("2001:db8::1".to_string())
        );

        // 2. Security headers & HSTS behavior
        let ok_mail: ResellerMailSender = Arc::new(|_| Box::pin(async { Ok(()) }));
        let reseller = ResellerInquiryService::with_sender(
            "sales@oneuptime.com".into(),
            Some("https://oneuptime.com".into()),
            2,
            20,
            60_000,
            None,
            ok_mail,
        )?;
        let state = HomeState::with_overrides(
            HomeServerConfig {
                host: "oneuptime.com".into(),
                home_url: "https://oneuptime.com".into(),
                ..HomeServerConfig::default()
            },
            BookStore::new_http(),
            reseller,
        )?;
        let runtime = RuntimeState::new("home", "OneUptime", "18.7.0", "sec");
        runtime.gate().open();
        let app = build_home_router(state, runtime);

        // Matching HTTPS host gets HSTS + nosniff + X-Frame-Options + Referrer-Policy
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header(header::HOST, "oneuptime.com")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()
                .get(header::X_CONTENT_TYPE_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
        assert_eq!(
            resp.headers()
                .get(header::X_FRAME_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("SAMEORIGIN")
        );
        assert_eq!(
            resp.headers()
                .get(header::REFERRER_POLICY)
                .and_then(|v| v.to_str().ok()),
            Some("strict-origin-when-cross-origin")
        );
        assert_eq!(
            resp.headers()
                .get("strict-transport-security")
                .and_then(|v| v.to_str().ok()),
            Some("max-age=31536000")
        );

        // Foreign host or localhost must NOT emit HSTS
        let foreign_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header(header::HOST, "status.customer.example")
                    .body(Body::empty())?,
            )
            .await?;
        assert!(foreign_resp
            .headers()
            .get("strict-transport-security")
            .is_none());

        let local_cfg = HomeServerConfig {
            host: "localhost".into(),
            home_url: "https://localhost".into(),
            ..HomeServerConfig::default()
        };
        let mut local_hdrs = HeaderMap::new();
        local_hdrs.insert(header::HOST, HeaderValue::from_static("localhost"));
        assert_eq!(
            strict_transport_security_for_request(&local_cfg, &local_hdrs),
            None
        );

        // 3. Rotating CF-Connecting-IP / leftmost XFF cannot bypass per-sender rate limit (limit=2)
        for attempt in 0..3 {
            let post = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(Method::POST)
                        .uri(RESELLER_INQUIRY_PATH)
                        .header(header::CONTENT_TYPE, "application/json")
                        .header(header::ORIGIN, "https://oneuptime.com")
                        .header("cf-connecting-ip", format!("1.2.3.{attempt}"))
                        .header("x-forwarded-for", format!("9.9.9.{attempt}, 198.51.100.77"))
                        .body(Body::from(serde_json::to_vec(&json!({
                            "name": "Jane",
                            "email": "jane@acme.com",
                            "company": "Acme",
                            "regions": "EU"
                        }))?))?,
                )
                .await?;
            if attempt < 2 {
                assert_eq!(post.status(), StatusCode::OK);
            } else {
                assert_eq!(post.status(), StatusCode::TOO_MANY_REQUESTS);
            }
        }

        // 4. Oversized body (> 64 KiB) on POST /resellers/contact is rejected with 413
        let huge = vec![b'a'; RESELLER_INQUIRY_MAX_BODY_BYTES + 1024];
        let oversized = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(RESELLER_INQUIRY_PATH)
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::ORIGIN, "https://oneuptime.com")
                    .header("x-forwarded-for", "198.51.100.88")
                    .body(Body::from(huge))?,
            )
            .await?;
        assert_eq!(oversized.status(), StatusCode::PAYLOAD_TOO_LARGE);

        Ok(())
    }

    #[tokio::test]
    async fn each_page_is_counted_in_the_http_metrics_under_its_route(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let counted = |route: &str, code: &str, class: &str| {
            http::SERVER_REQUEST_COUNT.sum_of(&[
                ("http.request.method", "GET"),
                ("http.route", route),
                ("http.response.status_code", code),
                ("status_class", class),
            ])
        };
        let air_gapped = || counted("/enterprise/air-gapped", "200", "2xx");
        let before = air_gapped();
        let app = open_app(HomeState::new(HomeServerConfig::default())?);
        let (status, _, _) = get_text(&app, "/enterprise/air-gapped").await?;
        assert_eq!(status, StatusCode::OK);
        // Written as Express took it, the same page and the same route.
        let (status, _, _) = get_text(&app, "/Enterprise/Air-Gapped/").await?;
        assert_eq!(status, StatusCode::OK);
        let (status, _, _) = get_text(&app, "/no-such-page-for-the-metrics").await?;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Each once, under the route the pages' router matched: never twice, never as
        // unmatched, which only a page no route takes is.
        assert_eq!(air_gapped() - before, 2.0);
        assert!(counted(http::UNMATCHED_ROUTE, "404", "4xx") >= 1.0);
        Ok(())
    }

    fn open_app(state: Arc<HomeState>) -> Router {
        let runtime = RuntimeState::new("home", "OneUptime", "18.7.0", "test");
        runtime.gate().open();
        build_home_router(state, runtime)
    }

    /// The text between `prefix` and the next `"` at each place `prefix` occurs in `html`.
    fn attribute_values<'a>(html: &'a str, prefix: &str) -> Vec<&'a str> {
        html.match_indices(prefix)
            .filter_map(|(at, _)| {
                let rest = &html[at + prefix.len()..];
                rest.find('"').map(|end| &rest[..end])
            })
            .collect()
    }

    #[tokio::test]
    async fn oss_friends_lists_each_project_under_its_own_category_only(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let state = HomeState::new(HomeServerConfig::default())?;
        let (status, _, html) = get_text(&open_app(state.clone()), "/oss-friends").await?;
        assert_eq!(status, StatusCode::OK);
        // oss-friends.ejs: `ossFriends.filter(friend => friend.category === category)`.
        let friends = &state.catalog.oss_friends.friends;
        let expected: Vec<String> = state
            .catalog
            .oss_friends
            .categories
            .iter()
            .map(|category| {
                let own = friends
                    .iter()
                    .filter(|friend| friend["category"].as_str() == Some(category))
                    .count();
                format!("{own} projects")
            })
            .collect();
        let shown: Vec<String> = html
            .match_indices(" projects</p>")
            .map(|(at, _)| {
                let count_starts = html[..at].rfind('>').map_or(0, |gt| gt + 1);
                format!("{} projects", &html[count_starts..at])
            })
            .collect();
        assert_eq!(shown, expected);
        assert_eq!(
            html.matches("hover:shadow-lg hover:ring-gray-300 transition-all duration-200")
                .count(),
            friends.len(),
            "every project once"
        );
        Ok(())
    }

    #[tokio::test]
    async fn air_gapped_lists_each_connection_once_under_its_default(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let state = HomeState::new(HomeServerConfig::default())?;
        let (status, _, html) =
            get_text(&open_app(state.clone()), "/enterprise/air-gapped").await?;
        assert_eq!(status, StatusCode::OK);
        // air-gapped.ejs: the connections on by default, then the others, each list
        // `connections.filter(connection => connection.onByDefault === group.onByDefault)`.
        let connections = state.catalog.air_gapped.hub["connections"]
            .as_array()
            .ok_or("the hub has no connections")?;
        let expected: Vec<&str> = [true, false]
            .into_iter()
            .flat_map(|on| {
                connections
                    .iter()
                    .filter(move |c| c["onByDefault"].as_bool() == Some(on))
                    .filter_map(|c| c["key"].as_str())
            })
            .collect();
        let shown = attribute_values(
            &html,
            r#"data-testid="air-gapped-connection" id="connection-"#,
        );
        assert_eq!(shown, expected);
        Ok(())
    }

    #[tokio::test]
    async fn about_lists_the_top_contributors_as_node_does(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use crate::github_stats::{GitHubContributor, GitHubContributorsWalk};
        let state = HomeState::new(HomeServerConfig::default())?;
        let contributor = |login: String, contributions: u64| GitHubContributor {
            login,
            avatar_url: String::new(),
            html_url: String::new(),
            contributions,
        };
        let mut contributors = vec![contributor("dependabot[bot]".into(), 900)];
        contributors.extend((0..40).map(|i| contributor(format!("user{i:02}"), 500 - i)));
        contributors.push(contributor("RenovateBot".into(), 1));
        contributors.push(contributor("Zed".into(), 0));
        state
            .github_stats
            .keep_contributors(GitHubContributorsWalk {
                contributors,
                complete: true,
            });

        let (status, _, html) = get_text(&open_app(state.clone()), "/about").await?;
        assert_eq!(status, StatusCode::OK);
        // What about.ejs shows for the same list: bots skipped, ten cards ranked 1 to 10, then
        // twenty avatars counted from index 10 (so user09 shows twice), then the rest as +13.
        let top: Vec<String> = (0..10).map(|i| format!("user{i:02}")).collect();
        let profiles: Vec<&str> = attribute_values(&html, r#"<a href="https://github.com/"#)
            .into_iter()
            .filter(|path| !path.contains('/'))
            .collect();
        assert_eq!(profiles, top);
        assert!(html.contains("491 commits"));
        let ranks: Vec<String> = (1..=10)
            .map(|rank| format!("\n                                {rank}\n"))
            .collect();
        assert!(
            ranks.iter().all(|rank| html.contains(rank.as_str())),
            "ranked 1 to 10"
        );
        let extras: Vec<String> = (9..29).map(|i| format!("user{i:02}")).collect();
        assert_eq!(attribute_values(&html, r#"<div title=""#), extras);
        assert!(html.contains("+13\n"));
        Ok(())
    }

    /// Every JSON-LD block on a page, parsed.
    fn json_ld_blocks(html: &str) -> Result<Vec<Value>, serde_json::Error> {
        html.split(r#"<script type="application/ld+json">"#)
            .skip(1)
            .filter_map(|rest| rest.split("</script>").next())
            .map(serde_json::from_str)
            .collect()
    }

    /// The `mainEntity` of the FAQPage block on `route`.
    async fn faq_questions(app: &Router, route: &str) -> Result<Value, Box<dyn std::error::Error>> {
        let (_, _, html) = get_text(app, route).await?;
        let blocks = json_ld_blocks(&html)?;
        let faq = blocks
            .into_iter()
            .find(|block| block["@type"] == "FAQPage")
            .ok_or("no FAQPage block")?;
        Ok(faq["mainEntity"].clone())
    }

    /// FAQs as the views write them for search engines, optionally taking backticks out
    /// (`faq.answer.split('`').join('')`).
    fn as_questions(faqs: &Value, without_backticks: bool) -> Value {
        let empty = Vec::new();
        let questions = faqs.as_array().unwrap_or(&empty).iter().map(|faq| {
            let answer = faq["answer"].as_str().unwrap_or("");
            let text = if without_backticks {
                answer.replace('`', "")
            } else {
                answer.to_string()
            };
            json!({
                "@type": "Question",
                "name": faq["question"],
                "acceptedAnswer": { "@type": "Answer", "text": text }
            })
        });
        Value::Array(questions.collect())
    }

    #[tokio::test]
    async fn breadcrumbs_are_written_as_schema_org_list_items(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let app = open_app(HomeState::new(HomeServerConfig::default())?);
        let (_, _, html) = get_text(&app, "/enterprise/air-gapped").await?;
        let blocks = json_ld_blocks(&html)?;
        let crumbs = blocks
            .iter()
            .find(|block| block["@type"] == "BreadcrumbList")
            .ok_or("no BreadcrumbList block")?;
        // head-social.ejs: each crumb as a ListItem with its position and full address.
        assert_eq!(
            crumbs["itemListElement"],
            json!([
                {"@type": "ListItem", "position": 1, "name": "Home", "item": "https://oneuptime.com/"},
                {"@type": "ListItem", "position": 2, "name": "Enterprise", "item": "https://oneuptime.com/enterprise/overview"},
                {"@type": "ListItem", "position": 3, "name": "Self-Hosted", "item": "https://oneuptime.com/enterprise/self-hosted"},
                {"@type": "ListItem", "position": 4, "name": "Air-Gapped", "item": "https://oneuptime.com/enterprise/air-gapped"}
            ])
        );
        Ok(())
    }

    #[tokio::test]
    async fn faqs_are_written_as_schema_org_questions() -> Result<(), Box<dyn std::error::Error>> {
        let state = HomeState::new(HomeServerConfig::default())?;
        let app = open_app(state.clone());
        let air_gapped = &state.catalog.air_gapped;
        assert_eq!(
            faq_questions(&app, "/enterprise/air-gapped").await?,
            as_questions(&air_gapped.hub["faqs"], true)
        );
        for (slug, raw) in &air_gapped.topics {
            let topic: Value = serde_json::from_str(raw.get())?;
            assert_eq!(
                faq_questions(&app, &format!("/enterprise/air-gapped/{slug}")).await?,
                as_questions(&topic["faqs"], true),
                "{slug}"
            );
        }
        // product-compare.ejs keeps the answers as they are.
        for (slug, raw) in &state.catalog.compare_page_locals {
            let locals: Value = serde_json::from_str(raw.get())?;
            assert_eq!(
                faq_questions(&app, &format!("/compare/{slug}")).await?,
                as_questions(&locals["productConfig"]["faq"], false),
                "{slug}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn reviews_show_each_reviewers_initials() -> Result<(), Box<dyn std::error::Error>> {
        let state = HomeState::new(HomeServerConfig::default())?;
        let app = open_app(state.clone());
        // review.ejs: `review.name.split(' ').map(n => n[0]).slice(0, 2).join('')`, for the
        // three columns of reviews in turn.
        let reviews = &state.catalog.reviews;
        let expected: Vec<String> = [&reviews.list1, &reviews.list2, &reviews.list3]
            .into_iter()
            .flat_map(|list| list.as_array().into_iter().flatten())
            .filter_map(|review| review["name"].as_str())
            .map(|name| {
                name.split(' ')
                    .map(|part| part.chars().next())
                    .take(2)
                    .flatten()
                    .collect()
            })
            .collect();
        assert_eq!(expected.len(), 30);
        for route in ["/enterprise/demo", "/enterprise/overview"] {
            let (_, _, html) = get_text(&app, route).await?;
            let shown: Vec<&str> = html
                .split(r#"<div class="flex h-9 w-9 items-center justify-center rounded-full "#)
                .skip(1)
                .filter_map(|rest| rest.split_once("\">")?.1.split("</div>").next())
                .map(str::trim)
                .collect();
            assert_eq!(shown, expected, "{route}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn the_code_of_conduct_is_dated_this_month() -> Result<(), Box<dyn std::error::Error>> {
        let app = open_app(HomeState::new(HomeServerConfig::default())?);
        let month = || chrono::Utc::now().format("%B %Y").to_string();
        let before = month();
        let (status, _, html) = get_text(&app, "/legal/code-of-conduct").await?;
        let after = month();
        assert_eq!(status, StatusCode::OK);
        // code-of-conduct.ejs: `new Date().toLocaleString('en-US', { month: 'long', year: 'numeric' })`.
        let dated =
            |month: &str| html.contains(&format!("Effective date: <strong>{month}</strong>"));
        assert!(dated(&before) || dated(&after));
        Ok(())
    }

    #[tokio::test]
    async fn the_privacy_policy_covers_connected_services_slack(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let app = open_app(HomeState::new(HomeServerConfig::default())?);
        let (status, _, html) = get_text(&app, "/legal/privacy").await?;
        assert_eq!(status, StatusCode::OK);
        for expected in [
            "<h3>Connected Services: Slack</h3>",
            "What we receive from Slack.",
            "channels:history",
            "groups:history",
            "im:history",
            "pins:read",
            "reactions:read",
            "users:read.email",
            "usergroups:write",
            "Active triggers only",
            "Private channel isolation and access controls.",
            "How we store and protect Slack data.",
            "Retention and deletion.",
            "privacy@oneuptime.com",
        ] {
            assert!(
                html.contains(expected),
                "expected /legal/privacy to contain {expected:?}"
            );
        }
        // Group DM scopes were removed from the manifest and must not be claimed.
        assert!(!html.contains("mpim:read"));
        assert!(!html.contains("mpim:history"));
        Ok(())
    }

    #[tokio::test]
    async fn the_home_page_names_who_air_gapped_installs_are_built_for(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let state = HomeState::new(HomeServerConfig::default())?;
        let (_, _, html) = get_text(&open_app(state.clone()), "/").await?;
        // home-air-gapped.ejs: the audiences' titles in lower case, as a list in a sentence.
        let names: Vec<String> = state.catalog.air_gapped.hub["audiences"]
            .as_array()
            .ok_or("no audiences")?
            .iter()
            .filter_map(|audience| audience["title"].as_str())
            .map(str::to_lowercase)
            .collect();
        let (last, rest) = names.split_last().ok_or("no audiences")?;
        let sentence = format!("Built for {} and {last}.", rest.join(", "));
        assert_eq!(
            sentence,
            "Built for government and defense, critical infrastructure and regulated industries."
        );
        assert!(html.contains(&sentence));
        Ok(())
    }

    #[tokio::test]
    async fn the_logo_roll_spaces_logos_in_whole_rems() -> Result<(), Box<dyn std::error::Error>> {
        let (_, _, html) = get_text(
            &open_app(HomeState::new(HomeServerConfig::default())?),
            "/pricing",
        )
        .await?;
        // logo-roll.ejs: `gap: <%= customerLogoGap / 16 %>rem`, with a 64 px gap.
        assert!(html.contains("gap: 4rem;\n      padding-right: 4rem;"));
        assert!(!html.contains("4.0rem"));
        Ok(())
    }

    /// The counts product-compare.ejs works out from a comparison page's locals, as the page
    /// shows them.
    fn node_compare_snippets(locals: &Value) -> Vec<String> {
        let config = &locals["productConfig"];
        let experience = &locals["compareExperience"];
        let empty = Vec::new();
        let scorecard = config["scorecard"].as_array().unwrap_or(&empty);
        let with_status = |statuses: &[&str]| {
            scorecard
                .iter()
                .filter(|row| statuses.contains(&row["competitorStatus"].as_str().unwrap_or("")))
                .count()
        };
        let rows: Vec<&Value> = config["items"]
            .as_array()
            .unwrap_or(&empty)
            .iter()
            .flat_map(|cat| cat["data"].as_array().unwrap_or(&empty).iter())
            .collect();
        let total = rows.len();
        let ticks = |column: &str| rows.iter().filter(|row| row[column] == "tick").count();
        let oneuptime_full = rows
            .iter()
            .filter(|row| {
                row["oneuptimeColumn"]
                    .as_str()
                    .is_some_and(|c| !c.trim().is_empty())
            })
            .count();
        let competitor_full = ticks("productColumn");
        let diff = rows
            .iter()
            .filter(|row| !(row["productColumn"] == "tick" && row["oneuptimeColumn"] == "tick"))
            .count();
        // EJS gives 0 for a page with no rows; dividing 0 ticks by 1 row gives it too.
        let comp_pct = (competitor_full as f64 / total.max(1) as f64 * 100.0).round();
        let tour = experience["tour"].as_array().unwrap_or(&empty);
        let initial = tour
            .iter()
            .rposition(|step| step["id"] == experience["initialTourStep"])
            .unwrap_or(0);
        let mut snippets = vec![
            format!(">{}/6 core</strong>", with_status(&["core"])),
            format!(
                ">{} gaps to bridge<",
                with_status(&["missing", "partial", "addon"])
            ),
            format!("See all {total} compared capabilities"),
            format!("Differences only ({diff})"),
            format!(">{competitor_full}/{total}<"),
            format!(">{oneuptime_full}/{total}<"),
            format!("style=\"width: {comp_pct}%\""),
            format!(">{:02} / {:02}<", initial + 1, tour.len()),
        ];
        let importer = &experience["switchPlan"]["importer"];
        if importer.is_object() {
            let records: u64 = importer["preview"]
                .as_array()
                .unwrap_or(&empty)
                .iter()
                .filter_map(|row| row["count"].as_u64())
                .sum();
            snippets.push(format!("data-import-total>{records}<"));
        }
        snippets
    }

    #[tokio::test]
    async fn comparison_pages_show_the_counts_node_works_out(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let state = HomeState::new(HomeServerConfig::default())?;
        let app = open_app(state.clone());
        for (slug, raw_locals) in &state.catalog.compare_page_locals {
            let locals: Value = serde_json::from_str(raw_locals.get())?;
            let (status, _, html) = get_text(&app, &format!("/compare/{slug}")).await?;
            assert_eq!(status, StatusCode::OK, "{slug}");
            for snippet in node_compare_snippets(&locals) {
                assert!(html.contains(&snippet), "/compare/{slug} lacks {snippet:?}");
            }
            // The other routes over leave out the importer when the page shows it on its own.
            let plan = &locals["compareExperience"]["switchPlan"];
            let has_importer = plan["importer"].is_object();
            let expected_routes: Vec<&str> = plan["routes"]
                .as_array()
                .ok_or("no routes")?
                .iter()
                .filter_map(|route| route["kind"].as_str())
                .filter(|kind| !(has_importer && *kind == "importer"))
                .collect();
            assert_eq!(
                attribute_values(&html, r#"data-switch-route=""#),
                expected_routes,
                "/compare/{slug}"
            );
        }
        Ok(())
    }

    #[test]
    fn host_names_lose_ports_and_trailing_dots_and_non_hosts_are_refused() {
        for (authority, expected) in [
            ("Example.COM.", Some("example.com")),
            ("example.com:8443", Some("example.com")),
            ("[2001:DB8::1]", Some("2001:db8::1")),
            ("[2001:db8::1]:443", Some("2001:db8::1")),
            ("", None),
            ("exa mple.com", None),
            ("example.com/path", None),
            ("user@example.com", None),
            ("example.com:", None),
            ("example.com:8a", None),
            ("2001:db8::1", None),
            ("[2001:db8::1", None),
            ("[2001:db8::1]x", None),
            ("[2001:db8::1]:", None),
            ("[2001:db8::1]:ab", None),
            (".", None),
        ] {
            assert_eq!(
                normalize_hostname(authority).as_deref(),
                expected,
                "{authority:?}"
            );
        }
    }

    #[test]
    fn hsts_is_only_sent_for_an_https_installation() {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, HeaderValue::from_static("oneuptime.com"));
        let https = HomeServerConfig::default();
        let http = HomeServerConfig {
            home_url: "http://oneuptime.com".into(),
            ..HomeServerConfig::default()
        };
        assert_eq!(
            strict_transport_security_for_request(&https, &headers),
            Some(format!("max-age={DEFAULT_HSTS_MAX_AGE_SECONDS}"))
        );
        assert_eq!(strict_transport_security_for_request(&http, &headers), None);
    }

    #[tokio::test]
    async fn security_headers_never_replace_ones_the_handler_set(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let state = HomeState::new(HomeServerConfig::default())?;
        let app = Router::new()
            .route(
                "/",
                get(|| async {
                    (
                        [
                            (header::X_CONTENT_TYPE_OPTIONS, "custom"),
                            (header::X_FRAME_OPTIONS, "DENY"),
                            (header::REFERRER_POLICY, "no-referrer"),
                            (header::STRICT_TRANSPORT_SECURITY, "max-age=60"),
                        ],
                        "ok",
                    )
                }),
            )
            .layer(middleware::from_fn_with_state(
                state.clone(),
                security_headers_middleware,
            ))
            .with_state(state);
        let request = Request::builder()
            .uri("/")
            .header(header::HOST, "oneuptime.com")
            .body(Body::empty())?;

        let resp = app.oneshot(request).await?;

        for (name, value) in [
            (header::X_CONTENT_TYPE_OPTIONS, "custom"),
            (header::X_FRAME_OPTIONS, "DENY"),
            (header::REFERRER_POLICY, "no-referrer"),
            (header::STRICT_TRANSPORT_SECURITY, "max-age=60"),
        ] {
            assert_eq!(
                resp.headers().get(&name).and_then(|v| v.to_str().ok()),
                Some(value),
                "{name}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn the_transport_peer_keys_the_reseller_limit_when_no_proxy_is_trusted(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let ok_mail: ResellerMailSender = Arc::new(|_| Box::pin(async { Ok(()) }));
        let reseller = ResellerInquiryService::with_sender(
            "sales@oneuptime.com".into(),
            None,
            1,
            20,
            60_000,
            None,
            ok_mail,
        )?;
        let config = HomeServerConfig {
            trusted_proxy_hops: 0,
            ..HomeServerConfig::default()
        };
        let state = HomeState::with_overrides(config, BookStore::new_http(), reseller)?;
        let app = open_app(state);
        let body = serde_json::to_vec(&json!({
            "name": "Jane",
            "email": "jane@acme.com",
            "company": "Acme",
            "regions": "EU"
        }))?;

        let mut statuses = Vec::new();
        for peer in ["192.0.2.10:5000", "192.0.2.10:5001", "192.0.2.11:5000"] {
            let peer: SocketAddr = peer.parse()?;
            let request = Request::builder()
                .method(Method::POST)
                .uri(RESELLER_INQUIRY_PATH)
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-forwarded-for", "203.0.113.1")
                .extension(ConnectInfo(peer))
                .body(Body::from(body.clone()))?;
            statuses.push(app.clone().oneshot(request).await?.status());
        }

        // Same peer address (any port) is one sender; the forwarded header is ignored.
        assert_eq!(
            statuses,
            [
                StatusCode::OK,
                StatusCode::TOO_MANY_REQUESTS,
                StatusCode::OK
            ]
        );
        Ok(())
    }

    #[test]
    fn ip_candidates_drop_ports_brackets_and_mapping_and_refuse_anything_else() {
        let too_long = "1".repeat(MAX_IP_CANDIDATE_LENGTH + 1);
        for (candidate, expected) in [
            ("203.0.113.7:51234", Some("203.0.113.7")),
            ("[2001:db8::1]", Some("2001:db8::1")),
            ("2001:DB8::1", Some("2001:db8::1")),
            ("::ffff:cb00:7107", Some("203.0.113.7")),
            ("", None),
            (too_long.as_str(), None),
            ("203.0.113.7:", None),
            ("203.0.113.7:80a", None),
            ("[2001:db8::1", None),
            ("[2001:db8::1]x", None),
            ("[2001:db8::1]:", None),
            ("[2001:db8::1]:ab", None),
        ] {
            assert_eq!(
                normalize_ip_candidate(candidate).as_deref(),
                expected,
                "{candidate:?}"
            );
        }
    }

    #[test]
    fn too_few_forwarded_entries_fall_back_to_the_transport_peer(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut one_entry = HeaderMap::new();
        one_entry.insert("x-forwarded-for", HeaderValue::from_static("203.0.113.9"));
        let peer: IpAddr = "192.0.2.55".parse()?;
        assert_eq!(
            extract_client_ip(&one_entry, Some(peer), 2).as_deref(),
            Some("192.0.2.55")
        );
        assert_eq!(extract_client_ip(&HeaderMap::new(), None, 1), None);
        Ok(())
    }

    /// A blog of two posts on the OpenTelemetry topic, the newer on another topic's tag too.
    fn agent_blog(dir: &std::path::Path) -> Result<PathBuf, Box<dyn std::error::Error>> {
        let blog_dir = dir.join("blog");
        for post in ["2026-10-01-otel-rust", "2026-10-02-collector"] {
            std::fs::create_dir_all(blog_dir.join("posts").join(post))?;
            std::fs::write(
                blog_dir.join("posts").join(post).join("README.md"),
                format!("# {post}\n\nBody of {post}.\n"),
            )?;
        }
        let blogs_json = serde_json::to_string(&json!([
            {
                "post": "2026-10-01-otel-rust",
                "title": "Rust OpenTelemetry Guide",
                "description": "Fast tracing",
                "tags": ["Rust", "OpenTelemetry"],
                "authorGitHubUsername": "alice"
            },
            {
                "post": "2026-10-02-collector",
                "title": "Collector pipelines",
                "description": "Receivers to exporters",
                "tags": ["OpenTelemetry Collector", "Kubernetes"],
                "authorGitHubUsername": "alice"
            }
        ]))?;
        std::fs::write(blog_dir.join("Blogs.json"), blogs_json)?;
        Ok(blog_dir)
    }

    /// `uri` asked for with these `Accept` lines.
    async fn get_accepting(
        app: &Router,
        uri: &str,
        accept: &[&str],
    ) -> Result<(StatusCode, HeaderMap, String), Box<dyn std::error::Error>> {
        let mut request = Request::builder().uri(uri);
        for line in accept {
            request = request.header(header::ACCEPT, *line);
        }
        let resp = app.clone().oneshot(request.body(Body::empty())?).await?;
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = resp.into_body().collect().await?.to_bytes();
        Ok((
            status,
            headers,
            String::from_utf8_lossy(&bytes).into_owned(),
        ))
    }

    #[tokio::test]
    async fn llms_txt_lists_the_posts_by_topic_with_their_markdown_copies(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let blog_root = agent_blog(dir.path())?;
        let state = HomeState::new(HomeServerConfig {
            blog_root,
            ..HomeServerConfig::default()
        })?;
        let app = open_app(state);

        // As Node's generateLlmsTxt and generateLlmsFullTxt list them: newest first.
        let topic = "## Blog: OpenTelemetry\n\n\
            - [Collector pipelines](https://oneuptime.com/blog/post/2026-10-02-collector/view): \
            Receivers to exporters ([Markdown](https://oneuptime.com/blog/post/2026-10-02-collector/markdown))\n\
            - [Rust OpenTelemetry Guide](https://oneuptime.com/blog/post/2026-10-01-otel-rust/view): \
            Fast tracing ([Markdown](https://oneuptime.com/blog/post/2026-10-01-otel-rust/markdown))";
        let (status, _, llms) = get_text(&app, "/llms.txt").await?;
        assert_eq!(status, StatusCode::OK);
        assert!(llms.contains(&format!(
            "\n\n## Blog\n\n- [All posts](https://oneuptime.com/blog): every post, newest first\n\n{topic}\n\n## Optional\n"
        )));
        let (_, _, full) = get_text(&app, "/llms-full.txt").await?;
        assert!(full.ends_with(&format!("{topic}\n")));
        Ok(())
    }

    /// Each request reaches the route Express gave it, whatever the case of its path and
    /// with one trailing slash or none: Node's server's answers, status, `Location` and
    /// type, to each (its post and tag here this fixture's).
    #[tokio::test]
    async fn a_request_reaches_the_route_express_gave_it() -> Result<(), Box<dyn std::error::Error>>
    {
        let dir = tempdir()?;
        let blog_root = agent_blog(dir.path())?;
        let state = HomeState::new(HomeServerConfig {
            blog_root,
            ..HomeServerConfig::default()
        })?;
        let app = open_app(state);

        let node_answers: &[(&str, StatusCode, Option<&str>, &str)] = &[
            (
                "/Demo/?utm_source=x",
                StatusCode::MOVED_PERMANENTLY,
                Some("/enterprise/demo?utm_source=x"),
                "",
            ),
            (
                "/DEMO",
                StatusCode::MOVED_PERMANENTLY,
                Some("/enterprise/demo"),
                "",
            ),
            ("/demo//", StatusCode::NOT_FOUND, None, "text/html"),
            ("/PRICING/", StatusCode::OK, None, "text/html"),
            ("/Pricing/?a=1", StatusCode::OK, None, "text/html"),
            ("//", StatusCode::NOT_FOUND, None, "text/html"),
            (
                "/blog/post/2026-10-01-otel-rust/VIEW",
                StatusCode::OK,
                None,
                "text/html",
            ),
            (
                "/BLOG/POST/2026-10-01-otel-rust/view/",
                StatusCode::OK,
                None,
                "text/html",
            ),
            (
                "/BLOG/TAG/OPENTELEMETRY/RSS.XML",
                StatusCode::MOVED_PERMANENTLY,
                Some("/blog/tag/opentelemetry/rss.xml"),
                "",
            ),
            (
                "/blog/tag/opentelemetry/RSS.XML/",
                StatusCode::OK,
                None,
                "application/rss+xml",
            ),
            (
                "/blog/tag/opentelemetry/rss.xml/",
                StatusCode::OK,
                None,
                "application/rss+xml",
            ),
            (
                "/Blog/Tag/OpenTelemetry/",
                StatusCode::MOVED_PERMANENTLY,
                Some("/blog/tag/opentelemetry"),
                "",
            ),
            (
                "/compare/datadog.md/",
                StatusCode::NOT_FOUND,
                None,
                "text/html",
            ),
            (
                "/Compare/datadog.md",
                StatusCode::NOT_FOUND,
                None,
                "text/plain",
            ),
            (
                "/compare/datadog.MD",
                StatusCode::NOT_FOUND,
                None,
                "text/html",
            ),
            (
                "/COMPARE/DATADOG/",
                StatusCode::NOT_FOUND,
                None,
                "text/html",
            ),
            (
                "/sitemap-tags-a/b.xml",
                StatusCode::NOT_FOUND,
                None,
                "text/html",
            ),
            ("/SITEMAP-TAGS-1.XML/", StatusCode::GONE, None, "text/plain"),
            (
                "/sitemap-tags-.xml",
                StatusCode::NOT_FOUND,
                None,
                "text/html",
            ),
            ("/sitemap-blog-1abc.xml", StatusCode::OK, None, "text/xml"),
            ("/sitemap-blog-%31.xml", StatusCode::OK, None, "text/xml"),
            ("/SITEMAP-BLOG-1.XML/", StatusCode::OK, None, "text/xml"),
            (
                "/sitemap-blog-0.xml",
                StatusCode::NOT_FOUND,
                None,
                "text/html",
            ),
            (
                "/sitemap-blog-abc.xml",
                StatusCode::NOT_FOUND,
                None,
                "text/html",
            ),
            (
                "/resellers/contact",
                StatusCode::NOT_FOUND,
                None,
                "text/html",
            ),
            (
                "/Resellers/Contact/",
                StatusCode::NOT_FOUND,
                None,
                "text/html",
            ),
            (
                "/ENTERPRISE/AIR-GAPPED/OBSERVABILITY",
                StatusCode::OK,
                None,
                "text/html",
            ),
            (
                "/enterprise/air-gapped/Observability/",
                StatusCode::OK,
                None,
                "text/html",
            ),
            (
                "/Integrations/OpenTelemetry",
                StatusCode::MOVED_PERMANENTLY,
                Some("/integrations"),
                "",
            ),
            ("/LEGAL/TERMS/", StatusCode::OK, None, "text/html"),
            (
                "/Legal/?x=1",
                StatusCode::MOVED_PERMANENTLY,
                Some("/legal/terms?x=1"),
                "",
            ),
            ("/Blog/", StatusCode::OK, None, "text/html"),
            ("/LLMS.TXT", StatusCode::OK, None, "text/plain"),
            ("/Robots.txt/", StatusCode::OK, None, "text/plain"),
        ];
        for &(path, status, location, content_type) in node_answers {
            let (answer, headers, body) = get_text(&app, path).await?;
            assert_eq!(answer, status, "{path}");
            assert_eq!(
                headers
                    .get(header::LOCATION)
                    .and_then(|value| value.to_str().ok()),
                location,
                "{path}"
            );
            if !content_type.is_empty() {
                let answered = headers
                    .get(header::CONTENT_TYPE)
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or_default();
                assert!(answered.starts_with(content_type), "{path}: {answered}");
            }
            if path.contains("AIR-GAPPED") || path.contains("air-gapped") {
                assert!(
                    body.contains(r#"<html lang="en" id="air-gapped-topic">"#),
                    "{path}"
                );
            }
        }
        for (path, body) in [
            ("/sitemap-blog-0.xml", "Invalid sitemap page"),
            ("/sitemap-blog-abc.xml", "Invalid sitemap page"),
            (
                "/Compare/datadog.md",
                "No markdown variant for this page. See /llms.txt for available content.",
            ),
        ] {
            assert_eq!(get_text(&app, path).await?.2, body, "{path}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_post_s_page_answers_markdown_to_whoever_asks_for_it_first(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let blog_root = agent_blog(dir.path())?;
        let state = HomeState::new(HomeServerConfig {
            blog_root,
            ..HomeServerConfig::default()
        })?;
        let app = open_app(state);

        // The e2e's agent asks for Markdown first; Express gives it Markdown.
        let page = "/blog/post/2026-10-01-otel-rust/view";
        for accept in [
            &["text/markdown, text/html, */*"][..],
            &["text/html;q=0.5", "text/markdown"][..],
        ] {
            let (status, headers, body) = get_accepting(&app, page, accept).await?;
            assert_eq!(status, StatusCode::OK, "{accept:?}");
            let header_of = |name: HeaderName| {
                headers
                    .get(name)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string)
            };
            assert_eq!(
                header_of(header::CONTENT_TYPE).as_deref(),
                Some("text/markdown; charset=utf-8")
            );
            assert_eq!(
                header_of(header::LINK).as_deref(),
                Some("<https://oneuptime.com/blog/post/2026-10-01-otel-rust/view>; rel=\"canonical\"")
            );
            assert_eq!(header_of(header::VARY).as_deref(), Some("Accept"));
            assert_eq!(
                header_of(header::CACHE_CONTROL).as_deref(),
                Some("private, max-age=600")
            );
            assert!(body.starts_with("# Rust OpenTelemetry Guide\n"));
            assert!(body.contains(
                "\n- Canonical: https://oneuptime.com/blog/post/2026-10-01-otel-rust/view\n"
            ));
        }

        // A browser, and a client that takes anything, get the page.
        for accept in [
            &["text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8"][..],
            &["*/*"][..],
            &[][..],
        ] {
            let (status, headers, body) = get_accepting(&app, page, accept).await?;
            assert_eq!(status, StatusCode::OK, "{accept:?}");
            assert!(body.contains("<html"), "{accept:?}");
            assert_eq!(
                headers.get(header::VARY).and_then(|v| v.to_str().ok()),
                Some("Accept")
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_configured_file_that_is_missing_is_a_404() -> Result<(), Box<dyn std::error::Error>>
    {
        let dir = tempdir()?;
        let state = HomeState::new(HomeServerConfig {
            install_script_path: Some(dir.path().join("Install.sh")),
            ..HomeServerConfig::default()
        })?;
        let (status, _, _) = get_text(&open_app(state), "/install.sh").await?;
        assert_eq!(status, StatusCode::NOT_FOUND);
        Ok(())
    }

    #[test]
    fn a_post_address_goes_into_its_canonical_link_as_encode_uri_writes_it() {
        let post = BlogPost {
            title: "T".into(),
            description: "D".into(),
            formatted_post_date: "Oct 1, 2026".into(),
            file_name: "odd".into(),
            tags: vec![],
            post_date: "2026-10-01".into(),
            blog_url: "https://oneuptime.com/blog/post/odd \u{1}\u{e9}/view".into(),
            contributors: vec![],
            html_body: String::new(),
            markdown_body: "Body".into(),
            social_media_image_url: String::new(),
            author: None,
            validation_status: None,
            validation_date: None,
            updated_date: None,
            formatted_updated_date: None,
        };
        let resp = blog_post_markdown_response(&post, "no-store", true);
        assert_eq!(resp.status(), StatusCode::OK);
        // BlogAPI.ts: `<${encodeURI(blogPost.blogUrl)}>; rel="canonical"`.
        assert_eq!(
            resp.headers()
                .get(header::LINK)
                .and_then(|v| v.to_str().ok()),
            Some("<https://oneuptime.com/blog/post/odd%20%01%C3%A9/view>; rel=\"canonical\"")
        );
        assert_eq!(
            resp.headers()
                .get(header::VARY)
                .and_then(|v| v.to_str().ok()),
            Some("Accept")
        );
    }

    #[tokio::test]
    async fn stylesheet_and_sprite_routes_404_once_their_content_is_gone(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let css = "body{margin:0}";
        let sheet = dir
            .path()
            .join(crate::assets::tailwind_stylesheet_file_name(css));
        std::fs::write(&sheet, css)?;
        let mut state = HomeState::new(HomeServerConfig {
            tailwind_dir: Some(dir.path().to_path_buf()),
            ..HomeServerConfig::default()
        })?;
        let sprite_href = state.icon_sprite.as_ref().ok_or("no sprite")?.href.clone();
        Arc::get_mut(&mut state)
            .ok_or("state is shared")?
            .icon_sprite = None;
        let app = open_app(state);
        let older_build = "/css/tailwind.0123456789ab.css";

        // Another build's address gets this build's sheet, uncached, while it exists.
        let (status, headers, body) = get_text(&app, older_build).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, css);
        assert_eq!(
            headers
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
        std::fs::remove_file(&sheet)?;

        for path in [older_build, sprite_href.as_str()] {
            assert_eq!(
                get_text(&app, path).await?.0,
                StatusCode::NOT_FOUND,
                "{path}"
            );
        }
        Ok(())
    }

    #[test]
    fn forwarded_lines_join_in_order_and_a_blank_trusted_entry_fails_closed(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let peer: IpAddr = "192.0.2.55".parse()?;
        let forwarded = |lines: &[&[u8]]| -> Result<HeaderMap, Box<dyn std::error::Error>> {
            let mut headers = HeaderMap::new();
            for line in lines {
                headers.append("x-forwarded-for", HeaderValue::from_bytes(line)?);
            }
            Ok(headers)
        };

        // Node joins repeated lines with ", ": the trusted (last) entry here is blank.
        let blank_last = forwarded(&[b"198.51.100.7", b""])?;
        assert_eq!(extract_client_ip(&blank_last, Some(peer), 1), None);
        // A line that is not text keeps its place and is never an address.
        let unreadable_last = forwarded(&[b"198.51.100.7", b"caf\xc3\xa9"])?;
        assert_eq!(extract_client_ip(&unreadable_last, Some(peer), 1), None);
        let unreadable_first = forwarded(&[b"caf\xc3\xa9", b"198.51.100.7"])?;
        assert_eq!(
            extract_client_ip(&unreadable_first, Some(peer), 1).as_deref(),
            Some("198.51.100.7")
        );
        // One blank line is no forwarded entry at all, so the peer answers; two join to ", ".
        let one_blank = forwarded(&[b""])?;
        assert_eq!(
            extract_client_ip(&one_blank, Some(peer), 1).as_deref(),
            Some("192.0.2.55")
        );
        let two_blank = forwarded(&[b"", b""])?;
        assert_eq!(extract_client_ip(&two_blank, Some(peer), 1), None);
        Ok(())
    }

    #[test]
    fn home_server_config_redacts_cluster_key_in_debug() {
        let cfg = HomeServerConfig {
            cluster_key: Some("super-secret-cluster-key-123".to_string()),
            ..HomeServerConfig::default()
        };
        let printed = format!("{cfg:?}");
        assert!(printed.contains("[REDACTED]"));
        assert!(!printed.contains("super-secret-cluster-key-123"));
    }

    #[tokio::test]
    async fn resellers_and_self_hosted_link_live_aws_enterprise_listing(
    ) -> Result<(), Box<dyn std::error::Error>> {
        const AWS_ENTERPRISE_URL: &str =
            "https://aws.amazon.com/marketplace/pp/prodview-zbaj5q6cglvdw";
        let state = HomeState::new(HomeServerConfig::default())?;
        let runtime = RuntimeState::new("home", "OneUptime", "18.7.0", "aws-listing");
        runtime.gate().open();
        let app = build_home_router(state, runtime);

        let (status, _, resellers_html) = get_text(&app, "/resellers").await?;
        assert_eq!(status, StatusCode::OK);
        assert!(
            resellers_html.contains(AWS_ENTERPRISE_URL),
            "/resellers should link the public AWS Enterprise listing"
        );
        assert!(
            !resellers_html.contains("cloud-marketplace-coming-soon"),
            "/resellers should no longer render a Coming soon badge for any marketplace listing"
        );

        let (md_status, _, resellers_md) = get_text(&app, "/resellers.md").await?;
        assert_eq!(md_status, StatusCode::OK);
        assert!(
            resellers_md.contains(&format!("[OneUptime Enterprise]({AWS_ENTERPRISE_URL})")),
            "/resellers.md should link the public AWS Enterprise listing"
        );
        assert!(
            !resellers_md.contains("coming soon"),
            "/resellers.md should not mark AWS Enterprise as coming soon"
        );

        let (sh_status, _, self_hosted_html) = get_text(&app, "/enterprise/self-hosted").await?;
        assert_eq!(sh_status, StatusCode::OK);
        assert!(
            self_hosted_html.contains(AWS_ENTERPRISE_URL),
            "/enterprise/self-hosted should link the public AWS Enterprise listing"
        );
        assert!(
            self_hosted_html.contains("AWS Marketplace<span class=\"sr-only\"> (opens in a new tab)</span></a>, <a href=\"https://marketplace.microsoft.com/en-us/product/oneupitme.oneuptime-enterprise\""),
            "/enterprise/self-hosted should join AWS and Microsoft with a comma separator"
        );
        Ok(())
    }

    #[tokio::test]
    async fn broken_marketing_links_are_fixed_and_redirected(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let state = HomeState::new(HomeServerConfig::default())?;
        let runtime = RuntimeState::new("home", "OneUptime", "18.7.0", "seo-links");
        runtime.gate().open();
        let app = build_home_router(state, runtime);

        for (from, to) in [
            ("/product/mcp", "/tool/mcp-server"),
            ("/contact", "/legal/contact"),
        ] {
            let (status, headers, _) = get_text(&app, from).await?;
            assert_eq!(status, StatusCode::MOVED_PERMANENTLY, "{from}");
            assert_eq!(
                headers.get(header::LOCATION).and_then(|v| v.to_str().ok()),
                Some(to),
                "{from}"
            );
        }

        let (compare_status, _, compare_html) = get_text(&app, "/compare/pagerduty").await?;
        assert_eq!(compare_status, StatusCode::OK);
        assert!(compare_html.contains(r#"href="/tool/mcp-server""#));
        assert!(!compare_html.contains(r#"href="/product/mcp""#));

        let (oss_status, _, oss_html) = get_text(&app, "/oss-friends").await?;
        assert_eq!(oss_status, StatusCode::OK);
        assert!(oss_html.contains(r#"href="/legal/contact""#));
        assert!(!oss_html.contains(r#"href="/contact""#));
        Ok(())
    }

    #[tokio::test]
    async fn static_fallback_percent_decodes_names_while_blocking_encoded_traversal_and_dotfiles(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let static_root = dir.path().join("static");
        std::fs::create_dir_all(&static_root)?;
        std::fs::write(static_root.join("my file.txt"), "hello world")?;
        std::fs::write(static_root.join(".env"), "SECRET=1")?;
        std::fs::write(dir.path().join("outside.txt"), "outside")?;

        let cfg = HomeServerConfig {
            static_dir: Some(static_root),
            ..HomeServerConfig::default()
        };
        let state = HomeState::new(cfg)?;
        let runtime = RuntimeState::new("home", "OneUptime", "18.7.0", "static-decode");
        runtime.gate().open();
        let app = build_home_router(state, runtime);

        let (ok_status, _, ok_body) = get_text(&app, "/my%20file.txt").await?;
        assert_eq!(ok_status, StatusCode::OK);
        assert_eq!(ok_body, "hello world");

        let (dot_status, _, _) = get_text(&app, "/%2eenv").await?;
        assert_eq!(dot_status, StatusCode::NOT_FOUND);

        let (trav_status, _, _) = get_text(&app, "/%2e%2e/outside.txt").await?;
        assert_eq!(trav_status, StatusCode::NOT_FOUND);
        Ok(())
    }

    /// Everybody who changed a post is shown with it, by the name they gave git themselves. One
    /// that ends the attribute it is shown in stays a name, on every page that shows people.
    #[tokio::test]
    async fn a_name_from_the_blogs_history_stays_a_name() -> Result<(), Box<dyn std::error::Error>>
    {
        let dir = tempdir()?;
        let (origin, blog_root) = (dir.path().join("origin"), dir.path().join("blog"));
        let git = |name: &str, email: &str, args: &[&str]| -> std::io::Result<()> {
            let out = git_command()
                .current_dir(dir.path())
                .args(args)
                .env("GIT_AUTHOR_NAME", name)
                .env("GIT_AUTHOR_EMAIL", email)
                .env("GIT_COMMITTER_NAME", "Merger")
                .env("GIT_COMMITTER_EMAIL", "merger@example.com")
                .output()?;
            assert!(out.status.success(), "git {args:?}: {out:?}");
            Ok(())
        };
        let commit_as = |name: &str, email: &str| {
            git(name, email, &["-C", "origin", "add", "-A"])?;
            let commit = ["commit", "-q", "--no-verify", "-m", "Fix typo"];
            git(name, email, &[&["-C", "origin"][..], &commit].concat())
        };

        let posts = ["2026-10-02-newer", "2026-10-01-older"];
        let blogs: Vec<Value> = posts
            .iter()
            .rev()
            .map(|post| {
                json!({
                    "post": post, "title": post, "tags": ["Kubernetes"],
                    "authorGitHubUsername": "ada",
                })
            })
            .collect();
        let write_posts = |text: &str| -> std::io::Result<()> {
            for post in posts {
                std::fs::create_dir_all(origin.join("posts").join(post))?;
                std::fs::write(origin.join("posts").join(post).join("README.md"), text)?;
            }
            Ok(())
        };
        git(
            "Ada",
            "ada@example.com",
            &["init", "-q", "-b", "main", "origin"],
        )?;
        std::fs::write(origin.join("Blogs.json"), json!(blogs).to_string())?;
        write_posts("Teh post.\n")?;
        commit_as("Ada", "1+ada@users.noreply.github.com")?;
        git("Ada", "ada@example.com", &["clone", "-q", "origin", "blog"])?;

        // Merged while the server runs, which pulls them: one is known by an address, the other
        // by a GitHub account.
        let people = [
            (r#"Mallory" onload="alert(1)"#, "mallory@example.net"),
            (
                r#"Trudy' onerror='alert(2)" autofocus onfocus="alert(3)"#,
                "7+trudy@users.noreply.github.com",
            ),
        ];
        for (name, email) in people {
            write_posts(&format!("The post, as {email} has it.\n"))?;
            commit_as(name, email)?;
        }
        let state = HomeState::new(HomeServerConfig {
            blog_root,
            ..HomeServerConfig::default()
        })?;
        state.blog.sync_from_git("blog.example.com", None).await?;
        let app = open_app(state);

        for path in [
            "/blog",
            "/blog/tag/kubernetes",
            "/blog/post/2026-10-01-older/view",
        ] {
            let (status, _, body) = get_text(&app, path).await?;
            assert_eq!(status, StatusCode::OK, "{path}");
            for (name, _) in people {
                let shown = name.replace('"', "&quot;").replace('\'', "&#39;");
                assert!(
                    body.contains(&format!(r#"alt="{shown}""#)),
                    "{path}: {name}"
                );
                assert!(!body.contains(name), "{path}: {name}");
            }
            // The quote alone would do.
            for handler in [r#"" onload=""#, r#"" autofocus"#, r#"" onfocus=""#] {
                assert!(!body.contains(handler), "{path}: {handler}");
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn blog_templates_escape_untrusted_metadata_and_sandbox_assets(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let blog_root = dir.path().join("blog");
        let post_slug = "2026-10-01-xss-check";
        let post_dir = blog_root.join("posts").join(post_slug);
        std::fs::create_dir_all(&post_dir)?;

        let payload_title = r#"Title"><img src=x onerror=alert(1)>"#;
        let payload_desc = r#"Desc"><script>alert(2)</script>"#;
        let payload_tag = r#"tag"><svg onload=alert(3)>"#;
        let payload_author_name = r#"Alice"><img src=x onerror=alert(4)>"#;
        let payload_bio = r#"Bio <script>alert(5)</script>"#;
        std::fs::write(
            blog_root.join("Blogs.json"),
            serde_json::json!([{
                "post": post_slug,
                "title": payload_title,
                "description": payload_desc,
                "tags": [payload_tag],
                "authorGitHubUsername": "alice",
            }])
            .to_string(),
        )?;
        std::fs::write(
            blog_root.join("Authors.json"),
            serde_json::json!({
                "alice": {
                    "name": payload_author_name,
                    "bio": payload_bio,
                }
            })
            .to_string(),
        )?;
        std::fs::write(
            post_dir.join("README.md"),
            "Author: [bad](javascript:alert(9))\n\nHello world.\n",
        )?;
        std::fs::write(post_dir.join("diagram.png"), b"png-bytes")?;
        std::fs::write(
            post_dir.join("vector.svg"),
            b"<svg><script>alert(1)</script></svg>",
        )?;
        std::fs::write(post_dir.join("evil.html"), b"<script>alert(1)</script>")?;
        std::fs::write(post_dir.join("evil.js"), b"alert(1)")?;

        let cfg = HomeServerConfig {
            blog_root,
            ..HomeServerConfig::default()
        };
        let state = HomeState::new(cfg)?;
        let runtime = RuntimeState::new("home", "OneUptime", "18.7.0", "blog-sec");
        runtime.gate().open();
        let app = build_home_router(state, runtime);

        // Blog list and post views must HTML-escape untrusted metadata and contributor names.
        for path in ["/blog", &format!("/blog/post/{post_slug}/view")] {
            let (status, _, body) = get_text(&app, path).await?;
            assert_eq!(status, StatusCode::OK, "{path}");
            assert!(!body.contains("<img src=x onerror=alert("), "{path}");
            assert!(!body.contains("<script>alert("), "{path}");
            assert!(!body.contains("<svg onload=alert("), "{path}");
            assert!(!body.contains("javascript:alert("), "{path}");
        }

        // Active HTML/JS blog assets are rejected with 404.
        for blocked in ["evil.html", "evil.js"] {
            let (status, _, _) =
                get_text(&app, &format!("/blog/post/{post_slug}/{blocked}")).await?;
            assert_eq!(status, StatusCode::NOT_FOUND, "{blocked}");
        }

        // Raster assets are served with sandbox CSP and nosniff (without forcing attachment).
        let (png_status, png_headers, _) =
            get_text(&app, &format!("/blog/post/{post_slug}/diagram.png")).await?;
        assert_eq!(png_status, StatusCode::OK);
        assert_eq!(
            png_headers
                .get(header::CONTENT_SECURITY_POLICY)
                .and_then(|v| v.to_str().ok()),
            Some("sandbox; default-src 'none'")
        );
        assert_eq!(
            png_headers
                .get(header::X_CONTENT_TYPE_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
        assert!(png_headers.get(header::CONTENT_DISPOSITION).is_none());

        // SVG assets are served with sandbox CSP, nosniff, and Content-Disposition: attachment.
        let (svg_status, svg_headers, _) =
            get_text(&app, &format!("/blog/post/{post_slug}/vector.svg")).await?;
        assert_eq!(svg_status, StatusCode::OK);
        assert_eq!(
            svg_headers
                .get(header::CONTENT_SECURITY_POLICY)
                .and_then(|v| v.to_str().ok()),
            Some("sandbox; default-src 'none'")
        );
        assert_eq!(
            svg_headers
                .get(header::X_CONTENT_TYPE_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
        assert_eq!(
            svg_headers
                .get(header::CONTENT_DISPOSITION)
                .and_then(|v| v.to_str().ok()),
            Some("attachment")
        );
        Ok(())
    }
}
