//! The MCP server's `search_docs` and `read_docs` over the docs the app hands its backend
//! (`ou_app::mcp_docs`): this checkout's docs, and an image's `FeatureSet/Docs`, searched and
//! read through `/mcp` without credentials, each answer in Node's words (`DocsTools.ts`) and
//! made of what the docs reader found. That the composed app hands its backend the image's docs
//! is checked in `compose`.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use ou_app::mcp_docs::McpDocs;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_frontend_host::docs::ai_reader::DocsAiReader;
use ou_frontend_host::testing::docs::{repo_docs_ai_source, repo_docs_root};
use ou_mcp::{
    build_router, CimdResolver, InMemoryApiKeyVerifier, InMemoryLiveAccessChecker, McpCatalog,
    McpDocsReader, McpOAuthConfig, McpOAuthServer, McpRateLimiter, McpState, PgMcpBackend,
    WritePolicy,
};
use serde_json::{json, Value};
use tower::ServiceExt;

use crate::support::{unreachable_pool, write, TestResult};

/// The MCP endpoint over the backend the app runs (on a database it never reaches: the docs
/// tools read none), with `docs` as its docs.
fn endpoint(docs: Option<McpDocs>) -> TestResult<Router> {
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(unreachable_pool()?, None)),
        PgServiceConfig::default(),
    ));
    let mut backend = PgMcpBackend::new(service);
    if let Some(docs) = docs {
        backend = backend.with_docs_reader(Arc::new(docs));
    }
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1000));
    let oauth = Arc::new(McpOAuthServer::new(
        McpOAuthConfig::new("https", "mcp.oneuptime.test", "test-signing-key"),
        Arc::new(CimdResolver::new()),
        Arc::new(InMemoryLiveAccessChecker::new()),
        Arc::new(McpRateLimiter::new(cache)),
    ));
    Ok(build_router(Arc::new(McpState::with_components(
        Arc::new(McpCatalog::build_from_schema_ir()),
        oauth,
        WritePolicy::default(),
        Arc::new(backend),
        Arc::new(InMemoryApiKeyVerifier::new()),
    ))))
}

/// Calls `tool` with `arguments` with no credential: whether the call failed, and what the
/// tool said - its `structuredContent`, once its text is checked to say the same.
async fn call(app: &Router, tool: &str, arguments: Value) -> TestResult<(bool, Value)> {
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments },
    });
    let request = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json")
        .body(Body::from(body.to_string()))?;
    let response = app.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let answer: Value = serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
    let result = &answer["result"];
    let text = result["content"][0]["text"].as_str().ok_or("no text")?;
    assert_eq!(
        serde_json::from_str::<Value>(text)?,
        result["structuredContent"]
    );
    Ok((
        result["isError"].as_bool().unwrap_or(false),
        result["structuredContent"].clone(),
    ))
}

/// A search's results as the tool answers them: Node's fields, from what the reader found.
async fn as_answered(docs: &McpDocs, query: &str, language: &str) -> TestResult<Value> {
    let hits = docs.search(query, language, 5).await?;
    Ok(Value::Array(
        hits.into_iter()
            .map(|hit| {
                let mut found = json!({
                    "page": hit.page,
                    "url": format!("/docs/{}", hit.page),
                    "title": hit.title,
                    "group": hit.group,
                    "summary": hit.summary,
                });
                if let Some(section) = hit.section {
                    found["url"] = json!(format!("/docs/{}#{}", hit.page, section.anchor));
                    found["section"] = json!({ "title": section.title, "anchor": section.anchor });
                }
                found
            })
            .collect(),
    ))
}

/// A page's Markdown file under `root` (`packages/App/FeatureSet/Docs`), without its title
/// line, and that line.
fn body_of(root: &Path, language: &str, page: &str) -> TestResult<(String, String)> {
    let markdown = std::fs::read_to_string(
        root.join("Content")
            .join(language)
            .join(format!("{page}.md")),
    )?;
    let (title_line, body) = markdown.split_once('\n').ok_or("a page of one line")?;
    Ok((title_line.to_string(), body.to_string()))
}

#[tokio::test]
async fn search_docs_and_read_docs_read_this_checkout_s_docs_without_credentials() -> TestResult {
    let root = repo_docs_root().ok_or("this checkout has no docs")?;
    let source = repo_docs_ai_source()?.ok_or("this checkout has no docs")?;
    let docs = McpDocs::new(Arc::new(DocsAiReader::new(source)));
    let app = endpoint(Some(docs.clone()))?;

    // A question finds the page that answers it, with the section that does, in Node's fields.
    let question = "How do I add a phone number for SMS notifications?";
    let (failed, found) = call(&app, "search_docs", json!({ "query": question })).await?;
    assert!(!failed, "{found}");
    let results = found["results"].as_array().ok_or("no results")?;
    assert_eq!(
        found,
        json!({
            "success": true,
            "query": question,
            "language": "en",
            "count": results.len(),
            "results": as_answered(&docs, question, "en").await?,
        })
    );
    assert!(!results.is_empty() && results.len() <= 5, "{found}");
    let hit = results
        .iter()
        .take(3)
        .find(|hit| hit["page"] == "notifications/notification-methods")
        .ok_or_else(|| format!("not in the first three: {found}"))?;
    let fields: BTreeSet<&str> = hit
        .as_object()
        .ok_or("a result is no object")?
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        fields,
        BTreeSet::from(["group", "page", "section", "summary", "title", "url"])
    );
    let anchor = hit["section"]["anchor"].as_str().ok_or("no section")?;
    assert!(!anchor.is_empty());
    assert_eq!(
        hit["url"],
        format!("/docs/notifications/notification-methods#{anchor}")
    );
    for field in ["title", "group", "summary"] {
        assert!(
            hit[field].as_str().is_some_and(|text| !text.is_empty()),
            "{field}: {hit}"
        );
    }

    // A page, read whole: its placeholders filled in, without its title line, with its sections.
    let (failed, page) = call(&app, "read_docs", json!({ "page": "probe/custom-probe" })).await?;
    assert!(!failed, "{page}");
    let (title_line, body) = body_of(&root, "en", "probe/custom-probe")?;
    assert!(body.contains("{{PROBE_IMAGE_TAG}}"));
    let markdown = page["markdown"].as_str().ok_or("no markdown")?;
    assert!(!markdown.contains("{{PROBE_IMAGE_TAG}}"), "{markdown}");
    assert!(markdown.contains("oneuptime/probe:"), "{markdown}");
    assert!(!markdown.contains(&title_line));
    let read = docs
        .read_page("probe/custom-probe", "en")
        .await?
        .ok_or("probe/custom-probe was not read")?;
    assert!(!read.sections.is_empty());
    assert_eq!(
        page,
        json!({
            "success": true,
            "page": "probe/custom-probe",
            "url": "/docs/probe/custom-probe",
            "title": read.title,
            "group": read.group,
            "language": "en",
            "sections": read.sections.iter().map(|section| json!({
                "title": section.title,
                "anchor": section.anchor,
            })).collect::<Vec<Value>>(),
            "markdown": read.markdown,
        })
    );

    // In German, the German copy, however the page is named.
    let (failed, german) = call(
        &app,
        "read_docs",
        json!({ "page": "/docs/de/status-pages/index.md", "language": "de" }),
    )
    .await?;
    assert!(!failed, "{german}");
    let (_, body) = body_of(&root, "de", "status-pages/index")?;
    assert_eq!(german["language"], "de");
    assert_eq!(german["page"], "status-pages/index");
    if !body.contains("{{") {
        assert_eq!(german["markdown"], body);
    }
    let english = docs
        .read_page("status-pages/index", "en")
        .await?
        .ok_or("status-pages/index was not read")?;
    assert_ne!(german["title"], english.title);
    let (failed, found) = call(
        &app,
        "search_docs",
        json!({ "query": "Statusseite erstellen", "language": "de" }),
    )
    .await?;
    assert!(!failed, "{found}");
    assert_eq!(found["language"], "de");
    assert_eq!(
        found["results"],
        as_answered(&docs, "Statusseite erstellen", "de").await?
    );
    assert_ne!(found["results"], json!([]));

    // A language the docs do not have reads the English docs, and is answered as asked.
    let (failed, found) = call(
        &app,
        "search_docs",
        json!({ "query": "status page", "language": "tlh" }),
    )
    .await?;
    assert!(!failed, "{found}");
    assert_eq!(found["language"], "tlh");
    assert_eq!(
        found["results"],
        as_answered(&docs, "status page", "en").await?
    );
    let (_, klingon) = call(
        &app,
        "read_docs",
        json!({ "page": "status-pages/index", "language": "tlh" }),
    )
    .await?;
    assert_eq!(klingon["language"], "en");
    assert_eq!(klingon["markdown"], english.markdown);

    // No query, and a page the docs do not have: the tool says so, as Node's did.
    let (failed, empty) = call(&app, "search_docs", json!({ "query": "  " })).await?;
    assert!(!failed);
    assert_eq!(
        empty,
        json!({ "success": false, "error": "A non-empty query string is required." })
    );
    let (failed, unknown) = call(&app, "read_docs", json!({ "page": "made/up-page" })).await?;
    assert!(!failed);
    assert_eq!(
        unknown,
        json!({
            "success": false,
            "error": "Documentation page \"made/up-page\" was not found. Use search_docs to find valid page paths.",
        })
    );
    Ok(())
}

/// An image's docs: two pages, one translated into German.
fn image_docs(app: &Path) -> TestResult {
    write(
        app,
        "FeatureSet/Docs/nav.json",
        json!([{
            "section": "Status Pages",
            "title": "Status Pages",
            "links": [
                { "title": "Overview", "url": "/docs/status-pages/index", "isGuide": false },
                { "title": "Custom Domains", "url": "/docs/status-pages/custom-domains", "isGuide": false },
            ],
        }])
        .to_string(),
    )?;
    write(
        app,
        "FeatureSet/Docs/Content/en/status-pages/index.md",
        "# Status Pages\n\nTell your customers what is happening.\n\n## Subscribers\n\nThey hear of every incident.\n",
    )?;
    write(
        app,
        "FeatureSet/Docs/Content/de/status-pages/index.md",
        "# Statusseiten\n\nSagen Sie Ihren Kunden, was passiert.\n\n## Abonnenten\n\nSie erfahren von jedem Vorfall.\n",
    )?;
    write(
        app,
        "FeatureSet/Docs/Content/en/status-pages/custom-domains.md",
        "# Custom Domains\n\nServe your status page on your own domain.\n\n## Certificates\n\nWe issue one for you.\n",
    )?;
    write(
        app,
        "FeatureSet/Docs/Locales/en.json",
        json!({ "navGroups": { "Status Pages": "Status Pages" }, "navLinks": { "Overview": "Overview", "Custom Domains": "Custom Domains" } }).to_string(),
    )?;
    write(
        app,
        "FeatureSet/Docs/Locales/de.json",
        json!({ "navGroups": { "Status Pages": "Statusseiten" }, "navLinks": { "Overview": "Überblick", "Custom Domains": "Eigene Domains" } }).to_string(),
    )?;
    Ok(())
}

#[tokio::test]
async fn an_image_s_docs_are_searched_and_read_an_untranslated_page_in_english() -> TestResult {
    let files = tempfile::tempdir()?;
    image_docs(files.path())?;
    let docs = McpDocs::from_app_files(files.path()).ok_or("the image's docs were not read")?;
    // Whatever else searches the image's docs reads them through the same reader.
    let others = McpDocs::from_app_files(files.path()).ok_or("the image's docs were not read")?;
    assert!(Arc::ptr_eq(docs.reader(), others.reader()));
    let app = endpoint(Some(docs))?;

    let (failed, found) = call(
        &app,
        "search_docs",
        json!({ "query": "eigene Domain", "language": "de" }),
    )
    .await?;
    assert!(!failed, "{found}");
    assert_eq!(
        found["results"][0],
        json!({
            "page": "status-pages/custom-domains",
            "url": "/docs/status-pages/custom-domains",
            "title": "Eigene Domains",
            "group": "Statusseiten",
            "summary": "Serve your status page on your own domain.",
        })
    );
    let (failed, found) = call(
        &app,
        "search_docs",
        json!({ "query": "Abonnenten", "language": "de" }),
    )
    .await?;
    assert!(!failed, "{found}");
    assert_eq!(
        found["results"][0],
        json!({
            "page": "status-pages/index",
            "url": "/docs/status-pages/index#abonnenten",
            "title": "Überblick",
            "group": "Statusseiten",
            "summary": "Sagen Sie Ihren Kunden, was passiert.",
            "section": { "title": "Abonnenten", "anchor": "abonnenten" },
        })
    );

    // A page not translated yet: the English copy, under the German nav's title.
    let (failed, page) = call(
        &app,
        "read_docs",
        json!({ "page": "status-pages/custom-domains", "language": "de" }),
    )
    .await?;
    assert!(!failed, "{page}");
    assert_eq!(
        page,
        json!({
            "success": true,
            "page": "status-pages/custom-domains",
            "url": "/docs/status-pages/custom-domains",
            "title": "Eigene Domains",
            "group": "Statusseiten",
            "language": "en",
            "sections": [{ "title": "Certificates", "anchor": "certificates" }],
            "markdown": "\nServe your status page on your own domain.\n\n## Certificates\n\nWe issue one for you.\n",
        })
    );
    Ok(())
}

#[tokio::test]
async fn an_image_without_the_docs_nav_has_no_docs_to_read_and_its_tools_say_so() -> TestResult {
    let files = tempfile::tempdir()?;
    image_docs(files.path())?;
    std::fs::remove_file(files.path().join("FeatureSet/Docs/nav.json"))?;
    let docs = McpDocs::from_app_files(files.path());
    assert!(docs.is_none());

    let app = endpoint(docs)?;
    let (failed, answer) = call(&app, "search_docs", json!({ "query": "status page" })).await?;
    assert!(failed, "{answer}");
    assert_eq!(answer["success"], false);
    assert_eq!(
        answer["error"],
        "This OneUptime server has no docs to read: its docs were not found when it started. Nothing was searched."
    );
    Ok(())
}
