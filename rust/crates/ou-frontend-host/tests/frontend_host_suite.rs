//! Comprehensive integration & guard test suite for `ou-frontend-host`
//! covering `tls`, `ingress`, `spa`, `docs`, `api_reference`, and `lib`.

use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Method, Request, StatusCode, Uri};
use http_body_util::BodyExt;
use ou_config::EnvSource;
use ou_frontend_host::api_reference::{
    generate_model_code_examples, is_master_admin_api_table, pascal_case_to_dashes,
    ApiReferenceEngine,
};
use ou_frontend_host::docs::{
    damerau_levenshtein, read_bounded_report_body, scrub_search_query_pii, DocsContentStore,
    DocsEngine, DocsNavGroup, DocsNavLink, DocsPlaceholderContext, DocsScreenManifest,
    SUPPORTED_DOCS_LANGUAGES,
};
use ou_frontend_host::ingress::{
    classify_ingress_route, classify_otlp_grpc_h2c_route, is_primary_host, redact_referer,
    resolve_forwarded_proto, resolve_request_id, upstream_unavailable_response, EdgeRateLimiter,
    IngressMetrics, StaticAssetCache, StatusPageMicroCache,
};
use ou_frontend_host::spa::{
    apply_product_branding_to_manifest, get_install_script_entry, install_not_found_text,
    is_frontend_static_file_path, is_route_reserved_against_spa_fallback,
    is_status_page_fallback_document_path, replace_product_name_words, served_version,
    should_skip_dashboard_fallback_route, should_skip_status_page_domain_fallback_route,
    stamp_diagnose_script, ProductBranding, SpaApp, SpaHostConfig, SpaHostState,
    StaticProductBrandingProvider,
};
use ou_frontend_host::testing::{Page, Pages, Store};
use ou_frontend_host::tls::{
    acme_dns01_record_name, acme_dns01_txt_value, normalize_hostname, parse_ssl_ecdh_curve,
    AcmeChallengeStore, AcmeConfig, IngressReadiness, KeyExchangeGroup, SniCertResolver,
    TlsAccessLogFields, TlsPolicy, TlsProtocolPolicy, TrustedProxyAllowlist,
};
use ou_frontend_host::{
    build_ingress_router, build_otlp_grpc_h2c_router, FrontendHostServer, FrontendHostState,
    IngressConfig,
};
use rustls::server::ResolvesServerCert;
use serde_json::json;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::tempdir;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn tls_policy_pqc_sni_acme_and_proxy_allowlist() -> TestResult {
    // Protocol policy parsing
    let (p_default, warn) = TlsProtocolPolicy::parse_env(None);
    assert!(warn.is_none());
    assert!(!p_default.rustls_versions().is_empty());

    let (p_13, warn_13) = TlsProtocolPolicy::parse_env(Some("TLSv1.3"));
    assert!(warn_13.is_none());
    assert_eq!(p_13.rustls_versions().len(), 1);

    let (_p_bad, warn_bad) = TlsProtocolPolicy::parse_env(Some("SSLv3"));
    assert!(warn_bad.is_some());

    // PQC & classical ECDH curve parsing
    let (curves, cw) = parse_ssl_ecdh_curve(Some("X25519MLKEM768:X25519:prime256v1:secp384r1"));
    assert!(cw.is_none());
    assert_eq!(curves.len(), 4);
    assert_eq!(curves[0], KeyExchangeGroup::X25519MlKem768);
    for g in &curves {
        assert!(!g.as_str().is_empty());
        let _ = g.to_rustls_group();
    }
    assert!(KeyExchangeGroup::parse("X25519MLKEM768").is_some());
    assert!(KeyExchangeGroup::parse("bogus-curve").is_none());

    // TlsPolicy & rustls ServerConfig build with SNI resolver
    let policy = TlsPolicy::from_env_values(
        Some("TLSv1.2 TLSv1.3"),
        Some("X25519MLKEM768:X25519"),
        Some("true"),
    );
    let _provider = policy.build_crypto_provider();
    let resolver = Arc::new(SniCertResolver::new("oneuptime.example.com")?);
    assert_eq!(resolver.primary_host(), "oneuptime.example.com");
    assert!(!resolver.has_own_cert());
    let dyn_resolver: Arc<dyn ResolvesServerCert> = resolver.clone();
    let _server_cfg = policy.build_server_config(dyn_resolver)?;
    let _fallback = resolver.resolve_for_host(Some("status.acme.test"));
    let _no_sni = resolver.resolve_for_host(None);

    // Readiness probe grace & sync transitions
    let readiness = IngressReadiness::with_grace(Duration::from_secs(60));
    assert!(readiness.is_live());
    assert!(!readiness.has_completed_first_sync());
    readiness.mark_synced();
    assert!(readiness.has_completed_first_sync());
    assert!(readiness.is_ready());

    // Hostname normalization & access log formatting
    assert_eq!(
        normalize_hostname("Status.ACME.Test:443"),
        "status.acme.test"
    );
    assert_eq!(normalize_hostname("[::1]:8443"), "[::1]");
    let pt = TlsAccessLogFields::plaintext();
    let line = pt.format_access_log_line("127.0.0.1", "GET", "/health", 200, "-", "req-1");
    assert!(line.contains("/health"));
    assert!(line.contains("req=req-1"));

    // TrustedProxyAllowlist
    let allow = TrustedProxyAllowlist::parse_env(Some("10.0.0.0/8,127.0.0.1"));
    assert!(allow.is_trusted(IpAddr::V4(Ipv4Addr::new(10, 1, 2, 3))));
    assert!(allow.is_trusted(IpAddr::V4(Ipv4Addr::LOCALHOST)));
    assert!(!allow.is_trusted(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 10))));

    // ACME config, challenge store & DNS-01 helpers
    let acme_cfg = AcmeConfig::default();
    assert!(acme_cfg.validate().is_ok());
    assert!(acme_cfg.uses_lets_encrypt_budget());
    let store = AcmeChallengeStore::new();
    store.set("tok-1", "tok-1.keyauth");
    assert_eq!(store.get("tok-1").as_deref(), Some("tok-1.keyauth"));
    store.remove("tok-1");
    assert!(store.get("tok-1").is_none());
    assert_eq!(
        acme_dns01_record_name("status.acme.test"),
        "_acme-challenge.status.acme.test"
    );
    assert!(!acme_dns01_txt_value("tok-1.keyauth").is_empty());

    Ok(())
}

#[tokio::test]
async fn ingress_classification_rate_limit_microcache_and_unavailable_responses() -> TestResult {
    // Route classification across primary and custom domains
    for path in [
        "/api/status",
        "/dashboard/projects",
        "/accounts/login",
        "/admin/settings",
        "/status-page/123",
        "/status-page-api/overview",
        "/docs/en/introduction/getting-started",
        "/reference/en/incident",
        "/otlp/v1/traces",
        "/install/agent.sh",
        "/.well-known/acme-challenge/abc",
        "/nginx_status",
        "/",
    ] {
        let _ = classify_ingress_route(path, true, true, true);
        let _ = classify_ingress_route(path, false, false, true);
        let _ = classify_ingress_route(path, false, true, false);
    }

    assert!(is_primary_host(Some("oneuptime.test"), "oneuptime.test"));
    assert!(!is_primary_host(
        Some("status.customer.test"),
        "oneuptime.test"
    ));

    // OTLP gRPC h2c classification
    let _ =
        classify_otlp_grpc_h2c_route("/opentelemetry.proto.collector.trace.v1.TraceService/Export");
    let _ = classify_otlp_grpc_h2c_route("/unknown/service");

    // Referer redaction, X-Forwarded-Proto, X-Request-ID
    let red = redact_referer("https://oneuptime.test/reset-password?token=secret-token&x=1");
    assert!(!red.contains("secret-token"));
    assert!(red.contains("[REDACTED]"));
    assert_eq!(resolve_forwarded_proto(Some("https"), false), "https");
    assert_eq!(resolve_forwarded_proto(None, false), "http");
    assert_eq!(resolve_forwarded_proto(None, true), "https");
    let rid = resolve_request_id(None);
    assert!(!rid.is_empty());
    assert_eq!(
        resolve_request_id(Some("deadbeef-custom-1")),
        "deadbeef-custom-1"
    );
    assert_eq!(resolve_request_id(Some("req-custom-1")).len(), 32);

    // Upstream unavailable responses (HTML vs JSON + Retry-After: 10)
    let html_503 = upstream_unavailable_response(
        StatusCode::SERVICE_UNAVAILABLE,
        Some("text/html,application/xhtml+xml"),
    );
    assert_eq!(html_503.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        html_503
            .headers()
            .get(header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok()),
        Some("10")
    );
    let json_502 = upstream_unavailable_response(StatusCode::BAD_GATEWAY, Some("application/json"));
    assert_eq!(json_502.status(), StatusCode::BAD_GATEWAY);
    let body = json_502.into_body().collect().await?.to_bytes();
    assert!(String::from_utf8_lossy(&body).contains("temporarily unavailable"));

    // Edge rate limiter
    assert!(EdgeRateLimiter::applies_to_path(
        "/status-page-api/overview"
    ));
    assert!(EdgeRateLimiter::applies_to_path("/public-dashboard-api/1"));
    assert!(!EdgeRateLimiter::applies_to_path("/api/incident"));
    let limiter = EdgeRateLimiter::new(1.0, 2.0);
    let ip = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 1));
    let now = Instant::now();
    assert!(limiter.check(ip, now));
    assert!(limiter.check(ip, now));
    assert!(!limiter.check(ip, now));

    // MicroCache & StaticAssetCache & Metrics
    let _mc = StatusPageMicroCache::new(1024 * 1024, Duration::from_secs(10));
    let sc = StaticAssetCache::new(1024 * 1024, Duration::from_secs(60));
    assert!(sc.get("missing").await.is_none());
    let metrics = IngressMetrics::default();
    let status_ok = metrics.nginx_status_response(IpAddr::V4(Ipv4Addr::LOCALHOST));
    assert_eq!(status_ok.status(), StatusCode::OK);
    let status_denied = metrics.nginx_status_response(IpAddr::V4(Ipv4Addr::new(198, 51, 100, 9)));
    assert_eq!(status_denied.status(), StatusCode::FORBIDDEN);

    Ok(())
}

#[tokio::test]
async fn spa_host_branding_env_js_install_scripts_and_custom_domain_handling_in_memory(
) -> TestResult {
    spa_host_branding_env_js_install_scripts_and_custom_domain_handling(Store::Memory).await
}

#[tokio::test]
async fn spa_host_branding_env_js_install_scripts_and_custom_domain_handling_on_postgres(
) -> TestResult {
    spa_host_branding_env_js_install_scripts_and_custom_domain_handling(Store::Postgres).await
}

async fn spa_host_branding_env_js_install_scripts_and_custom_domain_handling(
    store: Store,
) -> TestResult {
    // Route fallback guards
    assert!(is_route_reserved_against_spa_fallback(
        &["/api", "/docs"],
        "/api/v1"
    ));
    assert!(should_skip_dashboard_fallback_route("/api/incident"));
    assert!(should_skip_status_page_domain_fallback_route(
        "/status-page-api/foo"
    ));
    assert!(is_frontend_static_file_path(
        "/dashboard",
        "/dashboard/assets/app-abc12345.js"
    ));
    assert!(is_status_page_fallback_document_path("/status-page/123"));
    assert!(!is_status_page_fallback_document_path("/incidents/123"));

    // Branding replacement & manifest rewriting
    let brand = ProductBranding {
        product_name: Some("Acme Status".to_string()),
        ..Default::default()
    };
    assert_eq!(brand.effective_product_name(), "Acme Status");
    assert!(brand.is_renamed());
    assert!(brand.is_customized());
    assert_eq!(
        replace_product_name_words("Welcome to OneUptime Dashboard", "Acme"),
        "Welcome to Acme Dashboard"
    );
    let manifest_in = json!({ "name": "OneUptime", "short_name": "OneUptime" });
    let manifest_out = apply_product_branding_to_manifest(&manifest_in, Some(&brand))
        .ok_or("expected branded manifest")?;
    assert_eq!(
        manifest_out.get("name").and_then(|v| v.as_str()),
        Some("Acme Status")
    );

    // Install script helpers
    assert!(get_install_script_entry("xcp-ng-agent").is_some());
    assert!(get_install_script_entry("nonexistent-script").is_none());
    assert_eq!(served_version("18.8.0"), Some("18.8.0"));
    assert!(served_version("unknown").is_none());
    let stamped = stamp_diagnose_script(b"SCRIPT_RELEASE=\"\"\necho hi\n", "18.8.0");
    assert!(String::from_utf8_lossy(&stamped).contains("18.8.0"));
    assert!(!install_not_found_text().is_empty());

    // Build real temp SPA root & test SpaHostState
    let dir = tempdir()?;
    let dash_dir = dir.path().join("dashboard");
    let sp_dir = dir.path().join("status-page");
    std::fs::create_dir_all(&dash_dir)?;
    std::fs::create_dir_all(&sp_dir)?;
    std::fs::write(dash_dir.join("app.js"), "console.log('ok');")?;

    let Some(mut pages) = Pages::new(store).await? else {
        return Ok(());
    };
    let status_page = pages
        .status_page(Page::titled("Acme Status", "All systems operational"))
        .await?;
    pages
        .status_page_domain(&status_page, "status.acme.test")
        .await?;
    let resolver = pages.resolver().await?;

    let mut roots = HashMap::new();
    roots.insert(SpaApp::Dashboard, dash_dir);
    roots.insert(SpaApp::StatusPage, sp_dir);

    let spa_cfg = SpaHostConfig {
        primary_host: "oneuptime.test".to_string(),
        http_protocol: "https".to_string(),
        app_public_dirs: roots,
        ..Default::default()
    };
    let spa_state = SpaHostState {
        config: Arc::new(spa_cfg),
        resolver,
        branding: Arc::new(StaticProductBrandingProvider(Some(brand))),
        rss_limiter: Arc::new(EdgeRateLimiter::default()),
        calendar_limits: ou_frontend_host::in_process_calendar_limits(),
    };

    let env_js = spa_state.render_env_js();
    assert!(env_js.contains("window.process.env"));

    // Serve SPA static file + reject path traversal
    let ok_js = spa_state.serve_spa_static_file(
        SpaApp::Dashboard,
        "oneuptime.test",
        "/dashboard/app.js",
        Some("gzip"),
    );
    assert_eq!(ok_js.status(), StatusCode::OK);
    let bad_trav = spa_state.serve_spa_static_file(
        SpaApp::Dashboard,
        "oneuptime.test",
        "/dashboard/../../etc/passwd",
        None,
    );
    assert!(bad_trav.status().is_client_error());

    // Handle SPA document request on primary host and custom status-page domain
    let mut primary_hdrs = HeaderMap::new();
    primary_hdrs.insert(header::HOST, HeaderValue::from_static("oneuptime.test"));
    let dash_resp = spa_state
        .handle_request(
            &primary_hdrs,
            &Uri::from_static("/dashboard/projects"),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        )
        .await;
    assert_eq!(dash_resp.status(), StatusCode::OK);
    let dash_body = dash_resp.into_body().collect().await?.to_bytes();
    assert!(String::from_utf8_lossy(&dash_body).contains("Acme Status"));

    let mut sp_hdrs = HeaderMap::new();
    sp_hdrs.insert(header::HOST, HeaderValue::from_static("status.acme.test"));
    let sp_resp = spa_state
        .handle_request(
            &sp_hdrs,
            &Uri::from_static("/"),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        )
        .await;
    assert_eq!(sp_resp.status(), StatusCode::OK);
    // A page search engines may index is sent without a robots header, as Node sends it;
    // its preview link is kept out of search results.
    assert_eq!(sp_resp.headers().get("x-robots-tag"), None);
    let sp_body = sp_resp.into_body().collect().await?.to_bytes();
    assert!(String::from_utf8_lossy(&sp_body).contains("<title>Acme Status</title>"));
    let mut primary_hdrs = HeaderMap::new();
    primary_hdrs.insert(header::HOST, HeaderValue::from_static("oneuptime.test"));
    let preview_resp = spa_state
        .handle_request(
            &primary_hdrs,
            &format!("/status-page/{status_page}").parse::<Uri>()?,
            IpAddr::V4(Ipv4Addr::LOCALHOST),
        )
        .await;
    assert_eq!(preview_resp.status(), StatusCode::OK);
    assert_eq!(
        preview_resp.headers().get("x-robots-tag"),
        Some(&HeaderValue::from_static("noindex, nofollow"))
    );

    Ok(())
}

#[tokio::test]
async fn docs_engine_17_locales_search_pii_scrub_and_api_reference_router() -> TestResult {
    assert_eq!(SUPPORTED_DOCS_LANGUAGES.len(), 17);
    assert_eq!(damerau_levenshtein("incidnet", "incident"), 1);
    let scrubbed = scrub_search_query_pii("contact alice@acme.com from 203.0.113.42");
    assert!(!scrubbed.contains("alice@acme.com"));
    assert!(!scrubbed.contains("203.0.113.42"));

    // Bounded report body check
    let hdrs = HeaderMap::new();
    assert!(read_bounded_report_body(&hdrs, b"{\"ok\":true}").is_ok());

    let mut memory_pages = HashMap::new();
    memory_pages.insert(
        ("en".to_string(), "introduction/getting-started".to_string()),
        "# Getting Started\n\nWelcome to OneUptime monitoring and incident management.\n"
            .to_string(),
    );
    memory_pages.insert(
        ("fr".to_string(), "introduction/getting-started".to_string()),
        "# Demarrage\n\nBienvenue sur OneUptime.\n".to_string(),
    );
    let content = DocsContentStore {
        content_root: None,
        static_root: None,
        memory_pages,
    };
    let nav = vec![DocsNavGroup {
        section: "Getting Started".to_string(),
        title: "Introduction".to_string(),
        links: vec![DocsNavLink {
            title: "Getting Started".to_string(),
            url: "/docs/introduction/getting-started".to_string(),
            is_guide: true,
        }],
    }];
    let docs = Arc::new(DocsEngine::new(
        "https://oneuptime.test",
        nav,
        content,
        DocsPlaceholderContext::default(),
        DocsScreenManifest::default(),
        HashMap::new(),
    ));

    assert_eq!(
        docs.first_page_in_category("introduction").as_deref(),
        Some("introduction/getting-started")
    );
    let en_html = docs
        .render_html_page("en", "introduction/getting-started")
        .await
        .ok_or("en html")?;
    assert!(en_html.contains("Welcome to OneUptime monitoring and incident management."));
    let fr_html = docs
        .render_html_page("fr", "introduction/getting-started")
        .await
        .ok_or("fr html")?;
    assert!(fr_html.contains("Bienvenue sur OneUptime."));
    // Untranslated locale falls back to English
    let de_html = docs
        .render_html_page("de", "introduction/getting-started")
        .await
        .ok_or("de fallback")?;
    assert!(de_html.contains("Welcome to OneUptime monitoring and incident management."));

    // Search index, llms.txt, llms-full.txt, sitemap, outline, glossary
    let idx = docs.search_index_for("en");
    let ans = idx.search("incidnet", "en", Some(5));
    assert!(!ans.results.is_empty());
    assert!(docs.get_llms_txt().await.contains("Getting Started"));
    assert!(docs
        .get_llms_full_txt()
        .await
        .contains("incident management"));
    assert!(docs.generate_sitemap_xml().contains("<urlset"));
    assert!(!docs.search_outline_for("en").is_empty());
    let _ = docs.glossary_for("en");

    // Docs HTTP router
    let docs_app = docs.into_router();
    for path in [
        "/docs/en/introduction/getting-started",
        "/docs/as-markdown/en/introduction/getting-started",
        "/docs/llms.txt",
        "/docs/llms-full.txt",
        "/docs/sitemap.xml",
    ] {
        let req = Request::builder()
            .method(Method::GET)
            .uri(path)
            .body(Body::empty())?;
        let resp = docs_app.clone().oneshot(req).await?;
        assert_eq!(resp.status(), StatusCode::OK, "docs route {path} failed");
    }

    // Schema-IR APIReference engine & router
    assert_eq!(
        pascal_case_to_dashes("IncidentStateTimeline"),
        "incident-state-timeline"
    );
    assert!(is_master_admin_api_table("GlobalConfig") || !is_master_admin_api_table("Incident"));
    let api_ref = Arc::new(ApiReferenceEngine::new(
        "https://oneuptime.test",
        true,
        None,
    ));
    assert!(!api_ref.catalog.resources.is_empty());
    if let Some(inc) = api_ref.catalog.find_resource("incident") {
        let ex = generate_model_code_examples(inc, "https://oneuptime.test");
        assert!(ex.curl_list.contains("/api/"));
    }
    let ref_app = api_ref.into_router();
    for path in [
        "/reference/en/introduction",
        "/reference/en/incident",
        "/reference/search-index/en.json",
    ] {
        let req = Request::builder()
            .method(Method::GET)
            .uri(path)
            .body(Body::empty())?;
        let resp = ref_app.clone().oneshot(req).await?;
        assert!(
            resp.status().is_success() || resp.status().is_redirection(),
            "reference route {path} returned {}",
            resp.status()
        );
    }

    // Top-level FrontendHostState + IngressConfig::from_env + routers
    let env = EnvSource::from_pairs([
        ("HOST", "oneuptime.test"),
        ("HTTP_PROTOCOL", "https"),
        ("BILLING_ENABLED", "true"),
        ("NGINX_OTLP_GRPC", "true"),
    ]);
    let icfg = IngressConfig::from_env(&env);
    assert_eq!(icfg.public_origin(), "https://oneuptime.test");
    let host_state = Arc::new(FrontendHostState::new(icfg)?);
    let _server = FrontendHostServer::new(Arc::clone(&host_state));
    let ingress_app = build_ingress_router(host_state, false);
    let health_resp = ingress_app
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/status/live")
                .body(Body::empty())?,
        )
        .await?;
    assert!(health_resp.status().is_success() || health_resp.status() == StatusCode::NOT_FOUND);
    let _grpc_router = build_otlp_grpc_h2c_router();

    Ok(())
}
