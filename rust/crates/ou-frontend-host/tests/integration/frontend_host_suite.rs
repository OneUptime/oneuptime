//! Comprehensive integration & guard test suite for `ou-frontend-host`
//! covering `spa`, `docs`, and `api_reference`.

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use ou_frontend_host::api_reference::{
    is_master_admin_api_table, pascal_case_to_dashes, ApiReferenceEngine,
};
use ou_frontend_host::docs::{
    read_bounded_report_body, scrub_search_query_pii, DocsContentStore, DocsEngine, DocsNavGroup,
    DocsNavLink, DocsPlaceholderContext, DocsScreenManifest, SUPPORTED_DOCS_LANGUAGES,
};
use ou_frontend_host::spa::{
    apply_product_branding_to_manifest, get_install_script_entry, install_not_found_text,
    is_frontend_static_file_path, is_route_reserved_against_spa_fallback,
    replace_product_name_words, served_version, should_skip_dashboard_fallback_route,
    should_skip_status_page_domain_fallback_route, stamp_diagnose_script, ProductBranding,
};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn routes_branding_and_install_scripts_are_read_as_node_reads_them() -> TestResult {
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

    Ok(())
}

#[tokio::test]
async fn docs_engine_17_locales_search_pii_scrub_and_api_reference_router() -> TestResult {
    assert_eq!(SUPPORTED_DOCS_LANGUAGES.len(), 17);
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
        .render_html_page("en", "introduction/getting-started", None)
        .await
        .ok_or("en html")?;
    assert!(en_html.contains("Welcome to OneUptime monitoring and incident management."));
    let fr_html = docs
        .render_html_page("fr", "introduction/getting-started", None)
        .await
        .ok_or("fr html")?;
    assert!(fr_html.contains("Bienvenue sur OneUptime."));
    // Untranslated locale falls back to English
    let de_html = docs
        .render_html_page("de", "introduction/getting-started", None)
        .await
        .ok_or("de fallback")?;
    assert!(de_html.contains("Welcome to OneUptime monitoring and incident management."));

    // Search index, llms.txt, llms-full.txt, sitemap, outline, glossary
    let ans = docs.search("incidnet", "en", Some(5)).await?;
    assert!(!ans.results.is_empty());
    assert!(docs.get_llms_txt().await.contains("Getting Started"));
    assert!(docs
        .get_llms_full_txt()
        .await
        .contains("incident management"));
    assert!(docs.generate_sitemap_xml().contains("<urlset"));
    assert!(!docs.search_outline_for("en").await?.is_empty());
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
    let incident = api_ref.catalog.find_resource("incident");
    let examples = incident.map(|incident| incident.examples());
    let listed = examples.as_ref().and_then(|examples| examples.first());
    assert!(listed.is_some_and(|list| list.path.starts_with("/api/incident/get-list")));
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

    Ok(())
}
