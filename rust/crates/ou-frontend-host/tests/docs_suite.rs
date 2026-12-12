//! The `/docs` engine (`src/docs.rs`) held to the Node docs server it ports,
//! `packages/App/FeatureSet/Docs`: its routes, redirects, pages, Markdown,
//! search and reports, each as Node answers it.

use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use ou_frontend_host::docs::{
    DocsContentStore, DocsEngine, DocsNavGroup, DocsNavLink, DocsPlaceholderContext,
    DocsScreenManifest,
};
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What a request was answered with: its status, its headers and its body as text.
struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
}

impl Answer {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }
}

fn link(title: &str, url: &str, is_guide: bool) -> DocsNavLink {
    DocsNavLink {
        title: title.to_string(),
        url: url.to_string(),
        is_guide,
    }
}

fn group(section: &str, title: &str, links: Vec<DocsNavLink>) -> DocsNavGroup {
    DocsNavGroup {
        section: section.to_string(),
        title: title.to_string(),
        links,
    }
}

/// A small DocsNav: two sections, a guide, a reference page and a link off the site.
fn nav() -> Vec<DocsNavGroup> {
    vec![
        group(
            "Get Started",
            "Introduction",
            vec![
                link(
                    "Getting Started",
                    "/docs/introduction/getting-started",
                    true,
                ),
                link("Glossary", "/docs/introduction/glossary", false),
            ],
        ),
        group(
            "Monitoring",
            "Monitor",
            vec![
                link("Website Monitor", "/docs/monitor/website-monitor", true),
                link("API Monitor", "/docs/monitor/api-monitor", false),
                link("Ping Monitor", "/docs/monitor/ping-monitor", false),
            ],
        ),
        group(
            "Get Started",
            "Community",
            vec![link(
                "GitHub",
                "https://github.com/OneUptime/oneuptime",
                false,
            )],
        ),
    ]
}

/// An engine over `pages` (`(lang, "category/page", markdown)`), kept in memory.
fn engine_with(nav: Vec<DocsNavGroup>, pages: &[(&str, &str, &str)]) -> DocsEngine {
    let memory_pages = pages
        .iter()
        .map(|(lang, key, md)| ((lang.to_string(), key.to_string()), md.to_string()))
        .collect();
    DocsEngine::new(
        "https://oneuptime.test/",
        nav,
        DocsContentStore {
            content_root: None,
            static_root: None,
            memory_pages,
        },
        DocsPlaceholderContext::default(),
        DocsScreenManifest::default(),
        HashMap::new(),
    )
}

fn router(engine: DocsEngine) -> Router {
    Arc::new(engine).into_router()
}

async fn send(app: &Router, request: Request<Body>) -> Result<Answer, Box<dyn std::error::Error>> {
    let response = app.clone().oneshot(request).await?;
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await?.to_bytes();
    Ok(Answer {
        status,
        headers,
        body: String::from_utf8(bytes.to_vec())?,
    })
}

async fn get(app: &Router, uri: &str) -> Result<Answer, Box<dyn std::error::Error>> {
    send(
        app,
        Request::builder()
            .method(Method::GET)
            .uri(uri)
            .body(Body::empty())?,
    )
    .await
}

const GETTING_STARTED: &str =
    "# Getting Started\n\nWelcome to OneUptime.\n\n## Install\n\nRun the installer.\n";

#[tokio::test]
async fn a_page_the_nav_does_not_list_is_the_docs_404() -> TestResult {
    // Node renders /docs/:lang/:category/:page only for a page DocsNav lists
    // (Index.ts: no currentCategory or currentNavLink is renderNotFound),
    // though its Markdown is there.
    let engine = engine_with(
        nav(),
        &[
            ("en", "introduction/getting-started", GETTING_STARTED),
            (
                "en",
                "drafts/unlisted",
                "# Unlisted\n\nNot in the nav yet.\n",
            ),
        ],
    );
    assert!(engine
        .render_html_page("en", "drafts/unlisted")
        .await
        .is_none());
    let app = router(engine);

    let unlisted = get(&app, "/docs/en/drafts/unlisted").await?;
    assert_eq!(unlisted.status, StatusCode::NOT_FOUND);
    assert!(!unlisted.body.contains("Not in the nav yet"));

    // The nav's own page, in any case it is asked for, is served.
    let listed = get(&app, "/docs/en/Introduction/Getting-Started").await?;
    assert_eq!(listed.status, StatusCode::OK);
    assert!(listed.body.contains("Run the installer."));
    Ok(())
}
