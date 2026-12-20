//! Built-in `rustls` + PQC + ACME/SNI TLS ingress, static frontend SPA host,
//! 17-locale `/docs` engine, and `ou-schema-ir`-powered `/reference` APIReference
//! (`#13756`, `#13767`).

pub mod acme;
pub mod acme_order_error;
#[cfg(feature = "testing")]
pub mod acme_testing;
pub mod api_reference;
pub mod dns01;
pub mod docs;
pub mod feeds;
pub mod ingress;
pub mod pg_resolver;
pub mod public_pages;
pub mod repo_docs;
pub mod site_links;
pub mod spa;
#[cfg(feature = "testing")]
pub mod testing;
pub mod tls;

pub use feeds::{
    calendar_etag, escape_ical_text, escape_xml, fold_ical_line, if_none_match_matches,
    maintenance_description_to_plain_text, render_public_dashboard_llms_txt,
    render_status_page_llms_txt, render_status_page_maintenance_ics, render_status_page_rss_xml,
    rss_etag, unfold_ical, IncidentDisplayMode, MaintenanceCalendarEvent,
    StatusPageMaintenanceFeedData, StatusPageRssAnnouncement, StatusPageRssEpisode,
    StatusPageRssFeedData, StatusPageRssIncident, StatusPageRssMaintenance,
    MAINTENANCE_CALENDAR_MAX_EVENTS,
};
pub use public_pages::{
    read_frontend_tailwind_classes, read_stylesheet_classes, status_page_loads_tailwind_runtime,
    stylesheet_holds_custom_code_classes,
};

use api_reference::ApiReferenceEngine;
use axum::body::Body;
use axum::extract::{ConnectInfo, Path as AxumPath, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use docs::{DocsContentStore, DocsEngine, DocsPlaceholderContext, DocsScreenManifest};
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder as AutoHttpBuilder;
use ingress::{
    classify_ingress_route, classify_otlp_grpc_h2c_route, is_primary_host, redact_referer,
    resolve_forwarded_proto, resolve_request_id, EdgeRateLimiter, IngressMetrics, StaticAssetCache,
    StatusPageMicroCache, HEADER_X_FORWARDED_PROTO, HEADER_X_REQUEST_ID,
};
use ou_config::EnvSource;
use ou_security::{
    InMemoryRateLimitStore, OnCallCalendarFeedRateLimit, OnCallCalendarFeedRateLimitConfig,
};
use spa::{
    DefaultProductBrandingProvider, InMemoryFrontendResolver, InstallScriptHost, SpaHostConfig,
    SpaHostState,
};
use std::collections::HashMap;
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tls::{
    normalize_hostname, AcmeChallengeStore, AcmeConfig, ListenerTopology, SniCertResolver,
    TlsAccessLogFields, TlsError, TlsPolicy, TrustedProxyAllowlist, DEFAULT_ACME_DIRECTORY_URL,
};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio_rustls::TlsAcceptor;
use tower::ServiceExt;

/// Top-level configuration for the `ou-frontend-host` ingress and frontend server.
#[derive(Debug, Clone)]
pub struct IngressConfig {
    /// Primary `HOST` (e.g. `"oneuptime.com"` or `"localhost"`).
    pub primary_host: String,
    /// Public HTTP protocol (`"http"` or `"https"`).
    pub http_protocol: String,
    /// Whether SaaS billing mode is active (`BILLING_ENABLED`).
    pub billing_enabled: bool,
    /// TLS protocol versions, PQC key exchange groups, and HTTP/2 ALPN policy.
    pub tls_policy: TlsPolicy,
    /// Port and dual-stack listener topology (`7849`, `7850`, `4317`, `7848`).
    pub listener_topology: ListenerTopology,
    /// Trusted PROXY protocol CIDR allowlist.
    pub trusted_proxy_allowlist: TrustedProxyAllowlist,
    /// Whether status-page micro-caching is enabled (`NGINX_STATUS_PAGE_PROXY_CACHE`).
    pub status_page_micro_cache_enabled: bool,
    /// Whether per-IP edge rate limiting is enabled (`NGINX_EDGE_RATE_LIMIT`).
    pub edge_rate_limit_enabled: bool,
    /// Whether ingest-tier access logs are emitted (`NGINX_INGEST_ACCESS_LOG`, default `true`).
    pub ingest_access_log_enabled: bool,
    /// Built-in ACME v2 client configuration.
    pub acme_config: AcmeConfig,
}

/// The configuration of an environment that sets nothing.
impl Default for IngressConfig {
    fn default() -> Self {
        Self::from_env(&EnvSource::default())
    }
}

impl IngressConfig {
    /// Parses `IngressConfig` from an `EnvSource` matching OneUptime's `config.example.env`.
    pub fn from_env(env: &EnvSource) -> Self {
        let mut warnings = Vec::new();
        let primary_host = env
            .get_non_empty("HOST")
            .unwrap_or_else(|| "localhost".to_string());
        // EnvironmentConfig.ts's HttpProtocol: exactly "https" or "http", as the frontends read
        // it, and http for anything else.
        let http_protocol = match env.get("HTTP_PROTOCOL") {
            Some("https") => "https",
            _ => "http",
        }
        .to_string();
        // BillingConfig.ts: billing is on for exactly "true", as the frontends read it.
        let billing_enabled = env.parse_bool("BILLING_ENABLED", false, true, &mut warnings);

        let tls_policy = TlsPolicy::from_env_values(
            env.get("NGINX_SSL_PROTOCOLS"),
            env.get("NGINX_SSL_ECDH_CURVE"),
            env.get("NGINX_HTTP2"),
        );
        // envsubst-on-templates.sh keeps each of nginx's switches for exactly "true": unset or
        // spelt any other way, it is off.
        let otlp_grpc_enabled = env.parse_bool("NGINX_OTLP_GRPC", false, true, &mut warnings);
        let proxy_protocol_enabled =
            env.parse_bool("NGINX_PROXY_PROTOCOL", false, true, &mut warnings);
        let trusted_proxy_allowlist =
            TrustedProxyAllowlist::parse_env(env.get("NGINX_PROXY_PROTOCOL_TRUSTED_ADDRESSES"));

        // Written before the port in nginx's `listen ${NGINX_LISTEN_ADDRESS}7849`: "0.0.0.0:"
        // or "[::]:" (config.example.env), an IPv6 address in brackets.
        let explicit_bind_addr = env.get_non_empty("NGINX_LISTEN_ADDRESS").and_then(|raw| {
            let address = raw.trim_end_matches(':');
            address
                .strip_prefix('[')
                .and_then(|bracketed| bracketed.strip_suffix(']'))
                .unwrap_or(address)
                .parse::<IpAddr>()
                .ok()
        });

        let listener_topology = ListenerTopology {
            explicit_bind_addr,
            otlp_grpc_enabled,
            http2_enabled: tls_policy.http2_enabled,
            proxy_protocol_enabled,
            ..ListenerTopology::default()
        };

        let status_page_micro_cache_enabled =
            env.parse_bool("NGINX_STATUS_PAGE_PROXY_CACHE", false, true, &mut warnings);
        let edge_rate_limit_enabled =
            env.parse_bool("NGINX_EDGE_RATE_LIMIT", false, true, &mut warnings);
        // nginx's `map "${NGINX_INGEST_ACCESS_LOG}" $ingest_access_log`: "off", "false", "0"
        // and "no" turn the log off, in any case (a map matches strings without regard to
        // it); anything else, unset included, keeps it on.
        let ingest_access_log_enabled = !env.get("NGINX_INGEST_ACCESS_LOG").is_some_and(|raw| {
            ["off", "false", "0", "no"]
                .iter()
                .any(|off| raw.eq_ignore_ascii_case(off))
        });

        let acme_config = AcmeConfig {
            directory_url: env
                .get_non_empty("ACME_DIRECTORY_URL")
                .unwrap_or_else(|| DEFAULT_ACME_DIRECTORY_URL.to_string()),
            contact_email: env.get_non_empty("ACME_EMAIL"),
            eab_kid: env.get_non_empty("ACME_EAB_KID"),
            eab_hmac_key: env.get_non_empty("ACME_EAB_HMAC_KEY"),
        };

        Self {
            primary_host,
            http_protocol,
            billing_enabled,
            tls_policy,
            listener_topology,
            trusted_proxy_allowlist,
            status_page_micro_cache_enabled,
            edge_rate_limit_enabled,
            ingest_access_log_enabled,
            acme_config,
        }
    }

    /// Returns the public base origin (`"{http_protocol}://{primary_host}"`).
    pub fn public_origin(&self) -> String {
        format!("{}://{}", self.http_protocol, self.primary_host)
    }
}

/// Shared state powering the full ingress, SPA host, install host, Docs, and APIReference server.
pub struct FrontendHostState {
    /// Ingress configuration.
    pub config: IngressConfig,
    /// Dynamic SNI certificate resolver.
    pub sni_resolver: Arc<SniCertResolver>,
    /// HTTP-01 ACME challenge token store.
    pub acme_challenges: AcmeChallengeStore,
    /// Connection and request counters for `/nginx_status`.
    pub metrics: Arc<IngressMetrics>,
    /// Status-page micro-cache.
    pub micro_cache: Arc<StatusPageMicroCache>,
    /// Immutable hashed static asset cache.
    pub asset_cache: Arc<StaticAssetCache>,
    /// Per-IP edge rate limiter.
    pub rate_limiter: Arc<EdgeRateLimiter>,
    /// Static SPA host state.
    pub spa: Arc<SpaHostState>,
    /// Preloaded `/install` script host.
    pub install_host: InstallScriptHost,
    /// 17-locale `/docs` engine.
    pub docs: Arc<DocsEngine>,
    /// `ou-schema-ir`-powered `/reference` engine.
    pub api_reference: Arc<ApiReferenceEngine>,
}

impl fmt::Debug for FrontendHostState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FrontendHostState")
            .field("primary_host", &self.config.primary_host)
            .field("billing_enabled", &self.config.billing_enabled)
            .finish()
    }
}

/// The maintenance calendars' limits, counted in this process alone: what a server counts in a
/// store of its replicas' is set on [`spa::SpaHostState::calendar_limits`].
pub fn in_process_calendar_limits() -> OnCallCalendarFeedRateLimit {
    OnCallCalendarFeedRateLimit::new(
        Arc::new(InMemoryRateLimitStore::new()),
        OnCallCalendarFeedRateLimitConfig::default(),
    )
}

impl FrontendHostState {
    /// Creates a ready-to-serve `FrontendHostState` with sensible defaults for `config`.
    pub fn new(config: IngressConfig) -> Result<Self, TlsError> {
        let sni_resolver = Arc::new(SniCertResolver::new(&config.primary_host)?);
        let origin = config.public_origin();
        let spa_cfg = SpaHostConfig {
            primary_host: config.primary_host.clone(),
            http_protocol: config.http_protocol.clone(),
            billing_enabled: config.billing_enabled,
            ..SpaHostConfig::default()
        };
        let spa = Arc::new(SpaHostState {
            config: Arc::new(spa_cfg),
            branding: Arc::new(DefaultProductBrandingProvider),
            resolver: Arc::new(InMemoryFrontendResolver::default()),
            rss_limiter: Arc::new(EdgeRateLimiter::default()),
            calendar_limits: in_process_calendar_limits(),
        });
        let docs = Arc::new(DocsEngine::new(
            origin.clone(),
            Vec::new(),
            DocsContentStore::default(),
            DocsPlaceholderContext::default(),
            DocsScreenManifest::default(),
            HashMap::new(),
        ));
        let api_reference = Arc::new(ApiReferenceEngine::new(
            origin,
            config.billing_enabled,
            None,
        ));
        let install_host = InstallScriptHost::from_in_memory("18.7.0", HashMap::new());
        Ok(Self {
            config,
            sni_resolver,
            acme_challenges: AcmeChallengeStore::new(),
            metrics: Arc::new(IngressMetrics::default()),
            micro_cache: Arc::new(StatusPageMicroCache::default()),
            asset_cache: Arc::new(StaticAssetCache::default()),
            rate_limiter: Arc::new(EdgeRateLimiter::default()),
            spa,
            install_host,
            docs,
            api_reference,
        })
    }
}

/// Builds the full Axum ingress router for HTTP (`listener_is_tls = false`, port `7849`)
/// or HTTPS (`listener_is_tls = true`, port `7850`).
pub fn build_ingress_router(state: Arc<FrontendHostState>, listener_is_tls: bool) -> Router {
    let install_router = state.install_host.clone().into_router();
    let docs_router = Arc::clone(&state.docs).into_router();
    let ref_router = Arc::clone(&state.api_reference).into_router();

    let ctx = Arc::new(RouterContext {
        state,
        listener_is_tls,
    });

    let core_routes = Router::new()
        .route(
            "/.well-known/acme-challenge/{token}",
            get(acme_challenge_handler),
        )
        .route("/nginx_status", get(nginx_status_handler))
        .route("/healthz/live", get(liveness_handler))
        .route("/healthz/ready", get(readiness_handler))
        .route("/sitemap-docs.xml", get(sitemap_docs_handler))
        .route("/sitemap-reference.xml", get(sitemap_reference_handler))
        .fallback(ingress_fallback_handler)
        .with_state(ctx);

    core_routes
        .merge(install_router)
        .merge(docs_router)
        .merge(ref_router)
}

/// Builds the cleartext OTLP gRPC (`h2c`, port `4317`) router accepting ONLY
/// `/opentelemetry.proto.collector.*` (`4 MiB` cap) and answering `404` on every other path.
pub fn build_otlp_grpc_h2c_router() -> Router {
    Router::new().fallback(|req: Request| async move {
        let path = req.uri().path();
        if let Some(decision) = classify_otlp_grpc_h2c_route(path) {
            let content_len = req
                .headers()
                .get(header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(0);
            if content_len > decision.max_body_bytes {
                return StatusCode::PAYLOAD_TOO_LARGE.into_response();
            }
            return (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "application/grpc")],
                Body::empty(),
            )
                .into_response();
        }
        StatusCode::NOT_FOUND.into_response()
    })
}

struct RouterContext {
    state: Arc<FrontendHostState>,
    listener_is_tls: bool,
}

/// Sets the request's id on `response`, as the App does on every answer.
fn with_request_id(mut response: Response, req_id: &str) -> Response {
    // resolve_request_id gives letters, digits and `._:-` alone: always a header value.
    let headers = response.headers_mut();
    headers.remove(&HEADER_X_REQUEST_ID);
    headers.extend(
        HeaderValue::from_str(req_id)
            .ok()
            .map(|value| (HEADER_X_REQUEST_ID.clone(), value)),
    );
    response
}

/// AcmeChallengeAPI.ts: a token's key authorization as Response.sendTextResponse sends text
/// (plain, nosniff), and an unknown token the NotFoundException Express's error handler answers
/// in JSON.
async fn acme_challenge_handler(
    State(ctx): State<Arc<RouterContext>>,
    AxumPath(token): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let req_id = resolve_request_id(
        headers
            .get(&HEADER_X_REQUEST_ID)
            .and_then(|v| v.to_str().ok()),
    );
    let response = match ctx.state.acme_challenges.get(&token) {
        Some(key_auth) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            ],
            key_auth,
        )
            .into_response(),
        None => (
            StatusCode::NOT_FOUND,
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            r#"{"error":"Challenge not found"}"#,
        )
            .into_response(),
    };
    with_request_id(response, &req_id)
}

/// nginx's `allow 127.0.0.1; allow ::1; deny all;` goes by the address the connection came
/// from, which no header can name. A request with none (one no listener of ours took) is
/// denied, as an address nginx does not allow is.
async fn nginx_status_handler(State(ctx): State<Arc<RouterContext>>, req: Request) -> Response {
    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED), |ci| ci.0.ip());
    ctx.state.metrics.nginx_status_response(peer)
}

/// A process that answers is live: liveness depends on nothing, neither the database nor the
/// certificates (`IngressReadiness::is_live` is always true).
async fn liveness_handler() -> Response {
    (StatusCode::OK, "ok").into_response()
}

async fn readiness_handler(State(ctx): State<Arc<RouterContext>>) -> Response {
    if ctx.state.sni_resolver.readiness().is_ready() {
        (StatusCode::OK, "ready").into_response()
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, "syncing certificates").into_response()
    }
}

async fn sitemap_docs_handler(State(ctx): State<Arc<RouterContext>>) -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/xml; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=600"),
        ],
        ctx.state.docs.generate_sitemap_xml(),
    )
        .into_response()
}

async fn sitemap_reference_handler(State(ctx): State<Arc<RouterContext>>) -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/xml; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=600"),
        ],
        ctx.state.api_reference.generate_sitemap_xml(),
    )
        .into_response()
}

async fn ingress_fallback_handler(State(ctx): State<Arc<RouterContext>>, req: Request) -> Response {
    ctx.state.metrics.requests.fetch_add(1, Ordering::Relaxed);
    let client_ip = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|ci| ci.0.ip())
        .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
    let headers = req.headers().clone();
    let uri = req.uri().clone();
    let path = uri.path();
    let req_id = resolve_request_id(
        headers
            .get(&HEADER_X_REQUEST_ID)
            .and_then(|v| v.to_str().ok()),
    );
    let forwarded_proto = resolve_forwarded_proto(
        headers
            .get(&HEADER_X_FORWARDED_PROTO)
            .and_then(|v| v.to_str().ok()),
        ctx.listener_is_tls,
    );
    let raw_host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let is_primary = is_primary_host(Some(raw_host), &ctx.state.config.primary_host);
    let decision = classify_ingress_route(
        path,
        is_primary,
        ctx.listener_is_tls,
        ctx.state.config.billing_enabled,
    );

    if decision.redirect_to_https {
        // nginx's `return 301 https://$host$request_uri`: a host and a request target that
        // came as a header and a URI, so always a header value.
        let location = format!(
            "https://{}{}",
            normalize_hostname(raw_host),
            uri.path_and_query().map_or(path, |pq| pq.as_str())
        );
        let response = (
            StatusCode::MOVED_PERMANENTLY,
            [(header::LOCATION, location)],
        );
        return with_request_id(response.into_response(), &req_id);
    }

    if ctx.state.config.edge_rate_limit_enabled
        && EdgeRateLimiter::applies_to_path(path)
        && !ctx
            .state
            .rate_limiter
            .check(client_ip, std::time::Instant::now())
    {
        return with_request_id(EdgeRateLimiter::too_many_requests_response(), &req_id);
    }

    if !decision.suppress_access_log {
        let raw_ref = headers
            .get(header::REFERER)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("-");
        let safe_ref = redact_referer(raw_ref);
        tracing::debug!(
            target: "ou_frontend_host::access",
            request_id = %req_id,
            proto = forwarded_proto,
            referer = %safe_ref,
            path = path,
            "ingress request"
        );
    }

    // X-Forwarded-Proto is what nginx tells the App (`proxy_set_header`), never the client.
    let response = ctx
        .state
        .spa
        .handle_request_with_method(req.method(), &headers, &uri, client_ip)
        .await;
    with_request_id(response, &req_id)
}

/// Top-level TLS + HTTP/HTTPS ingress server hosting `rustls` (with PQC + SNI),
/// Axum routes, and bounded 10-second graceful connection draining.
#[derive(Debug, Clone)]
pub struct FrontendHostServer {
    state: Arc<FrontendHostState>,
}

impl FrontendHostServer {
    /// Creates a new `FrontendHostServer` from `state`.
    pub fn new(state: Arc<FrontendHostState>) -> Self {
        Self { state }
    }

    /// Returns a reference to the shared state.
    pub fn state(&self) -> &Arc<FrontendHostState> {
        &self.state
    }

    /// Builds a `tokio_rustls::TlsAcceptor` configured with the active `TlsPolicy` and `SniCertResolver`.
    pub fn build_tls_acceptor(&self) -> Result<TlsAcceptor, TlsError> {
        let concrete = Arc::clone(&self.state.sni_resolver);
        let resolver: Arc<dyn rustls::server::ResolvesServerCert> = concrete;
        let server_cfg = self.state.config.tls_policy.build_server_config(resolver)?;
        Ok(TlsAcceptor::from(server_cfg))
    }

    /// Serves HTTP/1.1 + HTTP/2 over TLS on `listener` until `shutdown` triggers,
    /// logging `tls_proto`/`tls_cipher`/`tls_group` and enforcing the graceful drain ceiling.
    pub async fn serve_https_on(
        &self,
        listener: TcpListener,
        mut shutdown: oneshot::Receiver<()>,
    ) -> Result<Vec<TlsAccessLogFields>, TlsError> {
        let acceptor = self.build_tls_acceptor()?;
        let router = build_ingress_router(Arc::clone(&self.state), true);
        let handshakes = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let mut tasks = tokio::task::JoinSet::new();

        loop {
            tokio::select! {
                _ = &mut shutdown => {
                    break;
                }
                accepted = listener.accept() => {
                    let Ok((stream, peer)) = accepted else {
                        continue;
                    };
                    let acceptor_c = acceptor.clone();
                    let router_c = router.clone();
                    let metrics_c = Arc::clone(&self.state.metrics);
                    let handshakes_c = Arc::clone(&handshakes);
                    metrics_c.accepts.fetch_add(1, Ordering::Relaxed);
                    tasks.spawn(async move {
                        metrics_c.active_connections.fetch_add(1, Ordering::Relaxed);
                        if let Ok(tls_stream) = acceptor_c.accept(stream).await {
                            let fields = TlsAccessLogFields::from_server_connection(tls_stream.get_ref().1);
                            handshakes_c.lock().push(fields);
                            let io = TokioIo::new(tls_stream);
                            let svc = service_fn(move |req: hyper::Request<hyper::body::Incoming>| {
                                let app = router_c.clone();
                                async move {
                                    let (mut parts, body) = req.into_parts();
                                    // The address the connection came from, as the HTTP
                                    // listener gives it: the edge rate limit and
                                    // /nginx_status go by it.
                                    parts.extensions.insert(ConnectInfo(peer));
                                    let axum_req = Request::from_parts(parts, Body::new(body));
                                    app.oneshot(axum_req).await
                                }
                            });
                            let _ = AutoHttpBuilder::new(TokioExecutor::new())
                                .serve_connection(io, svc)
                                .await;
                        }
                        metrics_c.active_connections.fetch_sub(1, Ordering::Relaxed);
                    });
                }
            }
        }

        let drain_limit = self
            .state
            .config
            .listener_topology
            .graceful_shutdown_timeout;
        let _ = tokio::time::timeout(drain_limit, async {
            while tasks.join_next().await.is_some() {}
        })
        .await;
        tasks.abort_all();

        let recorded = handshakes.lock().clone();
        Ok(recorded)
    }

    /// Serves plaintext HTTP on `listener` (port `7849`) until `shutdown` fires, then waits
    /// for the open connections to finish. axum's server answers a failed connection by closing
    /// it, never by stopping: it returns `Ok` once `shutdown` has fired, and nothing else.
    pub async fn serve_http_on(
        &self,
        listener: TcpListener,
        shutdown: oneshot::Receiver<()>,
    ) -> std::io::Result<()> {
        let router = build_ingress_router(Arc::clone(&self.state), false);
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(async move {
            let _ = shutdown.await;
        })
        .await
    }
}
