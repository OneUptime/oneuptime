//! The API reference's SEO head metadata (canonical, alternate links, and
//! meta description), as Node's `APIReference/Utils/Seo.ts` and `head.ejs`
//! render them.

use crate::lib_api_reference_suite::static_root;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use ou_frontend_host::api_reference::{ApiReferenceEngine, TRANSLATED_REFERENCE_PAGES};
use std::sync::Arc;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const ORIGIN: &str = "https://oneuptime.test";

/// Extracts the `content` attribute value from `<meta name="description" content="...">`.
fn meta_description_of(html: &str) -> Option<&str> {
    let prefix = "<meta name=\"description\" content=\"";
    let rest = html.split_once(prefix)?.1;
    Some(rest.split_once("\">")?.0)
}

/// A guide written in every language is its own canonical page, with the
/// others as alternates; a resource's page names its English page and lists
/// none.
#[tokio::test]
async fn a_translated_guide_names_itself_and_a_resource_its_english_page() -> TestResult {
    let engine = ApiReferenceEngine::new(format!("{ORIGIN}/"), true, static_root());
    assert!(TRANSLATED_REFERENCE_PAGES.contains(&"authentication"));

    let guide = engine
        .render_page_html("de", "authentication", None)
        .await
        .ok_or("the guide is a page")?;
    assert!(guide.contains(&format!(
        "<link rel=\"canonical\" href=\"{ORIGIN}/reference/de/authentication\">"
    )));
    assert!(guide.contains(&format!(
        "<link rel=\"alternate\" hreflang=\"fr\" href=\"{ORIGIN}/reference/fr/authentication\">"
    )));
    assert!(guide.contains(&format!(
        "<link rel=\"alternate\" hreflang=\"x-default\" href=\"{ORIGIN}/reference/en/authentication\">"
    )));

    let resource = engine
        .render_page_html("de", "monitor", None)
        .await
        .ok_or("the monitor is a page")?;
    assert!(resource.contains(&format!(
        "<link rel=\"canonical\" href=\"{ORIGIN}/reference/en/monitor\">"
    )));
    assert!(!resource.contains("rel=\"alternate\""));
    Ok(())
}

/// Every `/reference/:lang/:page` document includes a non-empty, HTML-escaped
/// `<meta name="description">` matching the page's content (guides, models,
/// analytics resources, self-hosted master admin guide, and data types).
#[tokio::test]
async fn reference_pages_render_non_empty_escaped_meta_description() -> TestResult {
    let engine = Arc::new(ApiReferenceEngine::new(
        format!("{ORIGIN}/"),
        false,
        static_root(),
    ));
    let app = Arc::clone(&engine).into_router();

    for (uri, expected_description) in [
        (
            "/reference/en/introduction",
            "API Reference for OneUptime",
        ),
        (
            "/reference/en/monitor",
            "Monitor is anything that monitors your API, Websites, IP, Network or more. You can also \
             create static monitor that does not monitor anything.",
        ),
        (
            "/reference/en/logs",
            "OpenTelemetry log records ingested from your services. Query, filter, and aggregate \
             structured logs across your project.",
        ),
        (
            "/reference/en/master-admin-apis",
            "Instance health and diagnostics APIs for self-hosted OneUptime, authenticated with the \
             instance master API key.",
        ),
        (
            "/reference/en/dashboard-view-config",
            "A dashboard&#39;s widgets and layout. Send it as a JSON object with its widgets in \
             `components`, as in the example - not wrapped in a `value`.",
        ),
    ] {
        let response = app
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty())?)
            .await?;
        assert_eq!(response.status(), StatusCode::OK, "{uri}");
        let body = response.into_body().collect().await?.to_bytes();
        let html = String::from_utf8(body.to_vec())?;
        let head = html
            .split_once("</head>")
            .map(|(head, _)| head)
            .ok_or("missing </head>")?;
        let description = meta_description_of(head)
            .ok_or_else(|| format!("{uri}: missing <meta name=\"description\"> in <head>"))?;
        assert!(!description.trim().is_empty(), "{uri}: empty description");
        assert_eq!(description, expected_description, "{uri}");
    }

    // Every page in the navigation catalog has a non-empty meta description.
    for page in engine.catalog.navigation_pages() {
        let html = engine
            .render_page_html("en", &page, None)
            .await
            .ok_or_else(|| format!("missing page {page}"))?;
        let description = meta_description_of(&html)
            .ok_or_else(|| format!("{page}: missing <meta name=\"description\">"))?;
        assert!(!description.trim().is_empty(), "{page}: empty description");
    }

    Ok(())
}
