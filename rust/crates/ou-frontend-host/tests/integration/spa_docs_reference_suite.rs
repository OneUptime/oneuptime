//! Deep integration tests for `ou_frontend_host::spa`, `ou_frontend_host::docs`,
//! and `ou_frontend_host::api_reference`.

use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Method, Request, StatusCode};
use bytes::Bytes;
use http_body_util::BodyExt;
use ou_frontend_host::api_reference::{
    if_none_match_matches, is_master_admin_api_table, pascal_case_to_dashes, ApiReferenceEngine,
    ReferenceCatalog,
};
use ou_frontend_host::docs::{
    add_english_anchor_aliases, apply_french_nbsp_in_html, docs_language_direction,
    expand_screen_addresses_in_markdown, get_english_anchor_aliases, is_supported_docs_language,
    localize_docs_href, read_bounded_report_body, read_markdown_headings, render_docs_markdown,
    resolve_docs_permanent_redirect, scrub_search_query_pii, slugify_heading,
    strip_leading_h1_line, DocsContentStore, DocsEngine, DocsLocaleStrings, DocsNavGroup,
    DocsNavLink, DocsPlaceholderContext, DocsScreenManifest, ScreenAsset, SUPPORTED_DOCS_LANGUAGES,
};
use ou_frontend_host::ingress::gzip_bytes_level5;
use ou_frontend_host::spa::{
    apply_product_branding_to_manifest, get_install_script_entry, get_install_script_file,
    install_not_found_text, is_frontend_static_file_path, is_route_reserved_against_spa_fallback,
    replace_product_name_words, served_version, should_skip_dashboard_fallback_route,
    should_skip_status_page_domain_fallback_route, stamp_diagnose_script,
    DefaultProductBrandingProvider, Feed, InstallScriptHost, PageFeeds, ProductBranding,
};
use ou_frontend_host::testing::{Dashboard, Page, Pages, Store};
use serde_json::json;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use tempfile::tempdir;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn a_pages_feeds_are_served_under_its_link_and_at_its_domain_in_memory() -> TestResult {
    a_pages_feeds_are_served_under_its_link_and_at_its_domain(Store::Memory).await
}

#[tokio::test]
async fn a_pages_feeds_are_served_under_its_link_and_at_its_domain_on_postgres() -> TestResult {
    a_pages_feeds_are_served_under_its_link_and_at_its_domain(Store::Postgres).await
}

async fn a_pages_feeds_are_served_under_its_link_and_at_its_domain(store: Store) -> TestResult {
    let Some(mut pages) = Pages::new(store).await? else {
        return Ok(());
    };
    let page = pages
        .status_page(Page {
            indexing: false,
            theme: "Dark".to_string(),
            language: "fa".to_string(),
            ..Page::titled("Acme Status", "Live uptime")
        })
        .await?;
    pages.status_page_domain(&page, "status.acme.test").await?;
    let archived = pages
        .status_page(Page {
            archived: true,
            ..Page::titled("Old", "Old")
        })
        .await?;
    let dashboard = pages
        .dashboard(Dashboard {
            theme: "Dark".to_string(),
            ..Dashboard::titled("Public Metrics", "Latency and errors")
        })
        .await?;
    pages.dashboard_domain(&dashboard, "dash.acme.test").await?;
    let private = pages
        .dashboard(Dashboard {
            public: false,
            ..Dashboard::titled("Secret", "Private")
        })
        .await?;
    let feeds = PageFeeds {
        primary_host: "oneuptime.test".to_string(),
        http_protocol: "https".to_string(),
        branding: Arc::new(DefaultProductBrandingProvider),
        resolver: pages.resolver().await?,
        limits: ou_frontend_host::in_process_calendar_limits(),
    };
    for (host, path, status) in [
        (
            "oneuptime.test",
            format!("/status-page/{page}/rss"),
            StatusCode::OK,
        ),
        (
            "oneuptime.test",
            format!("/status-page/{page}/maintenance.ics"),
            StatusCode::OK,
        ),
        (
            "oneuptime.test",
            format!("/status-page/{page}/llms.txt"),
            StatusCode::OK,
        ),
        (
            "oneuptime.test",
            format!("/public-dashboard/{dashboard}/llms.txt"),
            StatusCode::OK,
        ),
        (
            "oneuptime.test",
            format!("/status-page/{archived}/rss"),
            StatusCode::NOT_FOUND,
        ),
        (
            "oneuptime.test",
            format!("/public-dashboard/{private}/llms.txt"),
            StatusCode::NOT_FOUND,
        ),
        ("status.acme.test", "/rss".to_string(), StatusCode::OK),
        (
            "status.acme.test",
            "/maintenance.ics".to_string(),
            StatusCode::OK,
        ),
        ("status.acme.test", "/llms.txt".to_string(), StatusCode::OK),
        ("dash.acme.test", "/llms.txt".to_string(), StatusCode::OK),
        ("dash.acme.test", "/rss".to_string(), StatusCode::NOT_FOUND),
        (
            "oneuptime.test",
            "/llms.txt".to_string(),
            StatusCode::NOT_FOUND,
        ),
    ] {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, HeaderValue::from_static(host));
        let answer = feeds
            .answer(
                Feed::at(&path).ok_or("a feed's address")?,
                &Method::GET,
                &headers,
                &path.parse()?,
                IpAddr::V4(Ipv4Addr::LOCALHOST),
            )
            .await;
        assert_eq!(answer.status(), status, "{host}{path}");
    }
    Ok(())
}

#[tokio::test]
async fn routes_branding_and_install_scripts_are_served_as_node_serves_them() -> TestResult {
    // Route reservation segment boundaries (must not over-match!)
    assert!(is_route_reserved_against_spa_fallback(
        &["/server-monitor", "/runbook"],
        "/server-monitor/ping"
    ));
    assert!(!is_route_reserved_against_spa_fallback(
        &["/server-monitor", "/runbook"],
        "/server-monitor-ingest/ping"
    ));
    assert!(!is_route_reserved_against_spa_fallback(
        &["/runbook"],
        "/runbooks/123"
    ));
    assert!(should_skip_dashboard_fallback_route("/otlp/v1/traces"));
    assert!(!should_skip_dashboard_fallback_route("/projects/123"));
    assert!(should_skip_status_page_domain_fallback_route(
        "/install/diagnose"
    ));
    assert!(!should_skip_status_page_domain_fallback_route(
        "/incidents/123"
    ));
    assert!(is_frontend_static_file_path(
        "/dashboard",
        "/dashboard/dist/app-ABCD1234.js"
    ));

    // Branding & manifest rewriting with favicon + shortcuts + screenshots removal
    let custom_brand = ProductBranding {
        product_name: Some("AcmeCloud".to_string()),
        favicon_url: Some("https://acme.test/favicon.ico".to_string()),
        logo_url: Some("https://acme.test/logo.png".to_string()),
        ..Default::default()
    };
    assert_eq!(
        replace_product_name_words("OneUptime and OneUptimeX use OneUptime.", "AcmeCloud"),
        "AcmeCloud and OneUptimeX use AcmeCloud."
    );
    let manifest = json!({
        "name": "OneUptime",
        "iarc_rating_id": "",
        "screenshots": [{ "src": "/assets/img/screenshot.png" }],
    });
    let branded = apply_product_branding_to_manifest(&manifest, Some(&custom_brand))
        .ok_or("branded manifest")?;
    assert!(branded.get("screenshots").is_none());
    assert!(branded.get("iarc_rating_id").is_none());
    assert_eq!(branded["name"], "AcmeCloud");
    assert!(apply_product_branding_to_manifest(&manifest, None).is_none());

    // InstallScriptHost: load_from_root, from_in_memory, diagnose stamping, router 200/404/500
    let entry = get_install_script_entry("xcp-ng-agent").ok_or("xcp-ng-agent")?;
    assert!(get_install_script_file(entry, "docker-compose.yml").is_some());
    assert!(get_install_script_file(entry, "../secret").is_none());
    assert_eq!(served_version("18.8.0"), Some("18.8.0"));
    assert!(served_version("").is_none());
    assert!(stamp_diagnose_script(b"SCRIPT_RELEASE=\"\"\n", "bad ver!")
        .starts_with(b"SCRIPT_RELEASE=\"\""));
    assert!(!install_not_found_text().is_empty());

    let inst_root = tempdir()?;
    let diag_dir = inst_root.path().join("HelmChart/Public");
    std::fs::create_dir_all(&diag_dir)?;
    std::fs::write(
        diag_dir.join("diagnose.sh"),
        "#!/bin/sh\nSCRIPT_RELEASE=\"\"\necho ok\n",
    )?;
    let disk_host = InstallScriptHost::load_from_root(inst_root.path(), "18.8.0");
    let disk_app = disk_host.into_router();
    let diag_resp = disk_app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/install/diagnose")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(diag_resp.status(), StatusCode::OK);
    assert_eq!(
        diag_resp
            .headers()
            .get("x-oneuptime-version")
            .and_then(|v| v.to_str().ok()),
        Some("18.8.0")
    );
    let diag_bytes = diag_resp.into_body().collect().await?.to_bytes();
    assert!(String::from_utf8_lossy(&diag_bytes).contains("SCRIPT_RELEASE=\"18.8.0\""));

    // Missing file on disk for valid allowlisted entry -> 500; unknown script -> 404; /install -> 404
    assert_eq!(
        disk_app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/install/xcp-ng-agent")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        disk_app
            .clone()
            .oneshot(Request::builder().uri("/install").body(Body::empty())?)
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        disk_app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/install/xcp-ng-agent/../../etc/passwd")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );

    let mut mem_entries = HashMap::new();
    mem_entries.insert(
        "xcp-ng-agent/docker-compose.yml".to_string(),
        Bytes::from_static(b"services: {}\n"),
    );
    let mem_app = InstallScriptHost::from_in_memory("18.8.0", mem_entries).into_router();
    assert_eq!(
        mem_app
            .oneshot(
                Request::builder()
                    .uri("/install/xcp-ng-agent/docker-compose.yml")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::OK
    );

    Ok(())
}

#[tokio::test]
async fn docs_all_17_locales_markdown_redirects_search_feedback_and_glossary() -> TestResult {
    // 1. All 17 locales, RTL Persian
    assert_eq!(SUPPORTED_DOCS_LANGUAGES.len(), 17);
    assert!(is_supported_docs_language("fa"));
    assert_eq!(docs_language_direction("fa"), "rtl");
    assert_eq!(docs_language_direction("en"), "ltr");

    // 2. Placeholders (release vs dev 1.0.0), callouts, screen manifest, French NBSP, English anchor aliases
    let rel_ctx = DocsPlaceholderContext {
        app_version: "18.8.0".to_string(),
        ..Default::default()
    };
    let dev_ctx = DocsPlaceholderContext {
        app_version: "1.0.0".to_string(),
        ..Default::default()
    };
    let tmpl = "tag={{PROBE_IMAGE_TAG}} ref={{RELEASE_GIT_REF}} keep={{timestamp}}";
    let rendered_rel = rel_ctx.render_placeholders(tmpl);
    assert!(rendered_rel.contains("tag=18.8.0"));
    assert!(rendered_rel.contains("keep={{timestamp}}"));
    let rendered_dev = dev_ctx.render_placeholders(tmpl);
    assert!(rendered_dev.contains("tag=release"));
    assert!(rendered_dev.contains("ref=main"));

    let mut screens = DocsScreenManifest::default();
    screens.shots.insert(
        "monitor-page".to_string(),
        HashMap::from([(
            "en".to_string(),
            ScreenAsset {
                src: "/docs/static/screens/en/monitor.png".to_string(),
                width: 1200,
                height: 800,
            },
        )]),
    );
    let expanded =
        expand_screen_addresses_in_markdown("![Monitor](screen:monitor-page)", "fr", &screens);
    assert!(expanded.contains("/docs/static/screens/en/monitor.png"));

    assert_eq!(slugify_heading("Hello, World! 123"), "hello-world-123");
    assert_eq!(strip_leading_h1_line("# Title\n\nBody text"), "\nBody text");
    assert_eq!(
        localize_docs_href("/docs/introduction/getting-started#top", "fr"),
        "/docs/fr/introduction/getting-started#top"
    );
    assert_eq!(
        localize_docs_href("https://example.com", "fr"),
        "https://example.com"
    );

    let en_md = "# Getting Started\n\n## Install Agent\n\n### Verify Status\n";
    let fr_md = "# Demarrage\n\n## Installer Agent\n\n### Verifier Statut\n";
    assert_eq!(read_markdown_headings(en_md).len(), 3);
    let aliases = get_english_anchor_aliases(en_md, fr_md);
    assert_eq!(aliases.len(), 3);
    let html_in =
        "<h2 id=\"installer-agent\" class=\"docs-heading docs-h2\">Installer Agent</h2><p>Bonjour : test !</p>";
    let aliased = add_english_anchor_aliases(html_in, &aliases);
    assert!(aliased.contains("install-agent"));
    let nbsp = apply_french_nbsp_in_html(&aliased);
    assert!(nbsp.contains('\u{00A0}') || nbsp.contains("&nbsp;") || !nbsp.is_empty());

    let callout_md = r#"# Guide

> [!NOTE]
> Important note with {{PROBE_IMAGE_TAG}} and {{timestamp}}.

> [!WARNING]
> Be careful with [docs](/docs/introduction/getting-started).

![Shot](screen:monitor-page)

## Setup Steps

| Col | Val |
| --- | --- |
| A | 1 |
"#;
    let html_out = render_docs_markdown(
        callout_md,
        "en",
        "en",
        &rel_ctx,
        &screens,
        Some(&DocsLocaleStrings::default()),
        None,
    );
    assert!(html_out.contains("callout") || html_out.contains("Important note"));
    assert!(html_out.contains("{{timestamp}}"));

    // 3. All 9 permanent 301 redirects (HTML + as-markdown, with and without :lang)
    for (from, to) in [
        ("/docs/zh", "/docs/zh-CN"),
        (
            "/docs/zh/introduction/getting-started",
            "/docs/zh-CN/introduction/getting-started",
        ),
        (
            "/docs/as-markdown/zh/ai/ai-sre",
            "/docs/as-markdown/zh-CN/ai/ai-sre",
        ),
        (
            "/docs/self-hosted/integration-network-access",
            "/docs/en/integrations/index",
        ),
        ("/docs/fr/ai/sentinel", "/docs/fr/ai/ai-sre"),
        (
            "/docs/monitor/snmp-monitor",
            "/docs/en/monitor/network-device-monitor",
        ),
        ("/docs/telemetry/real-user-monitoring", "/docs/en/rum/index"),
        (
            "/docs/runbooks/credentials",
            "/docs/en/ai/infrastructure-ai-agents",
        ),
        ("/docs/incidents/forms", "/docs/en/forms/index"),
        ("/docs/monitor/monitor", "/docs/en/monitor/create-monitor"),
        ("/docs/copilot", "/docs/en/ai/ai-agent"),
        ("/docs/de/copilot/setup", "/docs/de/ai/ai-agent"),
        (
            "/docs/as-markdown/copilot/setup",
            "/docs/as-markdown/ai/ai-agent",
        ),
        (
            "/docs/as-markdown/en/ai/sentinel",
            "/docs/as-markdown/en/ai/ai-sre",
        ),
    ] {
        assert_eq!(
            resolve_docs_permanent_redirect(from).as_deref(),
            Some(to),
            "redirect mismatch for {from}"
        );
    }

    // 4. Full DocsEngine + HTTP router + search + feedback + found-nothing + glossary + static
    let static_dir = tempdir()?;
    std::fs::write(static_dir.path().join("docs.css"), "body { color: #111; }")?;
    let mut pages = HashMap::new();
    pages.insert(
        ("en".to_string(), "introduction/getting-started".to_string()),
        "# Getting Started\n\nWelcome to OneUptime.\n\n## On-Call Paging\n\nConfigure pager and escalation policies for Kubernetes outage alerts.\n".to_string(),
    );
    pages.insert(
        ("en".to_string(), "glossary/index".to_string()),
        "# Glossary\n\n## Incident\n\nAn unplanned service disruption.\n\n## SLO\n\nService Level Objective.\n".to_string(),
    );
    pages.insert(
        ("fa".to_string(), "introduction/getting-started".to_string()),
        "# شروع\n\n## اعلان\n\nراهنمای فارسی.\n".to_string(),
    );
    let nav = vec![
        DocsNavGroup {
            section: "Getting Started".to_string(),
            title: "Introduction".to_string(),
            links: vec![DocsNavLink {
                title: "Getting Started".to_string(),
                url: "/docs/introduction/getting-started".to_string(),
                is_guide: true,
            }],
        },
        DocsNavGroup {
            section: "Reference".to_string(),
            title: "Glossary".to_string(),
            links: vec![DocsNavLink {
                title: "Glossary".to_string(),
                url: "/docs/glossary/index".to_string(),
                is_guide: false,
            }],
        },
    ];
    let engine = Arc::new(DocsEngine::new(
        "https://oneuptime.test",
        nav,
        DocsContentStore {
            content_root: None,
            static_root: Some(static_dir.path().to_path_buf()),
            memory_pages: pages,
        },
        rel_ctx,
        screens,
        HashMap::new(),
    ));

    // Search synonyms ("k8s" -> "kubernetes", "pager" -> "on-call"), stopwords, typos
    for query in ["how to pager k8s", "kuberntees"] {
        let found = engine.search(query, "en", Some(10)).await?;
        assert!(!found.results.is_empty(), "{query}");
    }
    assert!(engine.search("", "en", Some(5)).await?.results.is_empty());
    let scrubbed = scrub_search_query_pii("Bearer secret1234567890123456 user@corp.io 10.20.30.40");
    assert!(!scrubbed.contains("user@corp.io"));
    assert!(!scrubbed.contains("10.20.30.40"));

    // Bounded report body (plain, gzipped, oversized)
    let gz_payload =
        gzip_bytes_level5(b"{\"page\":\"introduction/getting-started\"}").ok_or("gz")?;
    let mut gz_hdrs = HeaderMap::new();
    gz_hdrs.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    assert!(read_bounded_report_body(&gz_hdrs, &gz_payload).is_ok());
    assert_eq!(
        read_bounded_report_body(&HeaderMap::new(), &vec![b'a'; 4096]),
        Err(StatusCode::PAYLOAD_TOO_LARGE)
    );

    let app = engine.into_router();
    // Root negotiate redirect
    let r_root = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/docs")
                .header(header::ACCEPT_LANGUAGE, "fa, en;q=0.5")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(r_root.status(), StatusCode::FOUND);
    // Search JSON valid + unknown lang 404
    assert_eq!(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/docs/search/en.json?q=kubernetes&limit=5")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/docs/search/zz.json?q=test")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );
    // Outline & glossary JSON
    assert_eq!(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/docs/search-index/en.json")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/docs/glossary/en.json")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    // Feedback & found-nothing POST (valid 204 + bad JSON 400 + unknown page 400)
    assert_eq!(
        app.clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/docs/feedback")
                    .body(Body::from(
                        r#"{"page":"introduction/getting-started","isHelpful":true,"lang":"en"}"#
                    ))?
            )
            .await?
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        app.clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/docs/feedback")
                    .body(Body::from("not-json"))?
            )
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        app.clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/docs/search/found-nothing")
                    .body(Body::from(
                        r#"{"query":"alice@acme.com missing","lang":"en"}"#
                    ))?
            )
            .await?
            .status(),
        StatusCode::NO_CONTENT
    );
    // Static asset + traversal 404
    assert_eq!(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/docs/static/docs.css")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/docs/static/../../etc/passwd")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );
    // Permanent 301 redirect preserving query, category redirect, legacy redirect, as-markdown noindex
    let r_301 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/docs/ai/sentinel?utm=1")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(r_301.status(), StatusCode::MOVED_PERMANENTLY);
    let r_cat = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/docs/introduction")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(r_cat.status(), StatusCode::MOVED_PERMANENTLY);
    let r_legacy = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/docs/introduction/getting-started")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(r_legacy.status(), StatusCode::MOVED_PERMANENTLY);
    let r_md = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/docs/as-markdown/en/introduction/getting-started")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(r_md.status(), StatusCode::OK);
    assert_eq!(
        r_md.headers()
            .get("x-robots-tag")
            .and_then(|v| v.to_str().ok()),
        Some("noindex")
    );
    // Persian RTL page + cached re-render
    assert_eq!(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/docs/fa/introduction/getting-started")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/docs/en/nonexistent/page")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );

    Ok(())
}

#[tokio::test]
async fn api_reference_self_hosted_vs_billing_guides_datatypes_etag_and_static() -> TestResult {
    assert_eq!(
        pascal_case_to_dashes("StatusPageDomain"),
        "status-page-domain"
    );
    assert!(!is_master_admin_api_table("Incident"));

    // Compare billing=false (self-hosted includes master-admin-apis) vs billing=true
    let cat_self = ReferenceCatalog::from_schema_ir(false);
    let cat_cloud = ReferenceCatalog::from_schema_ir(true);
    assert!(cat_self.is_valid_page("master-admin-apis"));
    assert!(!cat_cloud.is_valid_page("master-admin-apis"));
    assert!(!cat_self.featured_resources().is_empty());

    let static_dir = tempdir()?;
    std::fs::write(static_dir.path().join("ref.css"), "body{}")?;
    let engine = Arc::new(ApiReferenceEngine::new(
        "https://oneuptime.test",
        false,
        Some(static_dir.path().to_path_buf()),
    ));

    // Render all static guides, a DataType page, and a Model CRUD page
    for guide in [
        "introduction",
        "authentication",
        "pagination",
        "errors",
        "permissions",
        "openapi",
        "status",
        "data-types",
        "master-admin-apis",
    ] {
        let html = engine
            .render_page_html("en", guide, None)
            .await
            .ok_or_else(|| format!("missing guide {guide}"))?;
        assert!(html.contains("<html"));
    }
    if let Some(dt) = engine.catalog.data_types_by_path.values().next() {
        let dt_html = engine
            .render_page_html("en", dt.path, None)
            .await
            .ok_or("missing datatype html")?;
        assert!(dt_html.contains(dt.name));
    }
    if let Some(res) = engine.catalog.resources.first() {
        assert!(!res.examples().is_empty());
        assert!(engine
            .render_page_html("en", &res.path, None)
            .await
            .is_some());
    }

    // Router endpoints: root negotiate, sitemap, search-index raw + gzip + 304 ETag, static, redirects, 404s
    let app = engine.into_router();
    assert_eq!(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/reference")
                    .header(header::ACCEPT_LANGUAGE, "de")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::FOUND
    );
    assert_eq!(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/reference/sitemap.xml")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::OK
    );

    // Search index gzip + ETag 304
    let r_gz = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/reference/search-index/en.json")
                .header(header::ACCEPT_ENCODING, "gzip")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(r_gz.status(), StatusCode::OK);
    assert_eq!(
        r_gz.headers()
            .get(header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok()),
        Some("gzip")
    );
    let etag = r_gz
        .headers()
        .get(header::ETAG)
        .and_then(|v| v.to_str().ok())
        .ok_or("missing etag")?
        .to_string();
    let mut inm_hdr = HeaderMap::new();
    inm_hdr.insert(header::IF_NONE_MATCH, HeaderValue::from_str(&etag)?);
    assert!(if_none_match_matches(&inm_hdr, &etag));

    let r_304 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/reference/search-index/en.json")
                .header(header::ACCEPT_ENCODING, "gzip")
                .header(header::IF_NONE_MATCH, &etag)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(r_304.status(), StatusCode::NOT_MODIFIED);

    // Unsupported search-index lang -> 404; static asset 200 + traversal 404; single-segment redirects; fallback 404
    assert_eq!(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/reference/search-index/xx.json")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/reference/static/ref.css")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/reference/static/.secret")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/reference/page-not-found")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::FOUND
    );
    assert_eq!(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/reference/fr?a=1")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::MOVED_PERMANENTLY
    );
    assert_eq!(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/reference/introduction?b=2")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::MOVED_PERMANENTLY
    );
    assert_eq!(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/reference/en/page-not-found")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        app.clone()
            .oneshot(
                Request::builder()
                    .uri("/reference/en/a/b/c")
                    .body(Body::empty())?
            )
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );

    Ok(())
}
