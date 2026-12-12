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

async fn get_with(
    app: &Router,
    uri: &str,
    name: header::HeaderName,
    value: &str,
) -> Result<Answer, Box<dyn std::error::Error>> {
    send(
        app,
        Request::builder()
            .method(Method::GET)
            .uri(uri)
            .header(name, value)
            .body(Body::empty())?,
    )
    .await
}

async fn post_json(
    app: &Router,
    uri: &str,
    body: &str,
) -> Result<Answer, Box<dyn std::error::Error>> {
    send(
        app,
        Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))?,
    )
    .await
}

fn json(answer: &Answer) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    Ok(serde_json::from_str(&answer.body)?)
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

const WEBSITE_MONITOR: &str =
    "# Website Monitor\n\nWatch a website.\n\n## Monitor Settings\n\nEach monitor checks the site.\n";
const API_MONITOR: &str =
    "# API Monitor\n\nWatch an API.\n\n## Monitor Requests\n\nEach monitor sends a request.\n";
const PING_MONITOR: &str =
    "# Ping Monitor\n\nPing a host.\n\n## Monitor Interval\n\nEach monitor pings.\n";

fn monitor_pages() -> Vec<(&'static str, &'static str, &'static str)> {
    vec![
        ("en", "introduction/getting-started", GETTING_STARTED),
        ("en", "monitor/website-monitor", WEBSITE_MONITOR),
        ("en", "monitor/api-monitor", API_MONITOR),
        ("en", "monitor/ping-monitor", PING_MONITOR),
    ]
}

#[tokio::test]
async fn search_reads_its_limit_as_node_number_and_never_refuses_a_query() -> TestResult {
    // Index.ts: `Number(req.query.limit)`, used only when finite and above 0, then
    // DocsSearch.rank's `min(30, max(1, floor(limit || 20)))`; a `q` that is not one
    // string (an array) is no query. Express never answers 400 for either.
    let app = router(engine_with(nav(), &monitor_pages()));
    let results = |answer: &Answer| -> Result<usize, Box<dyn std::error::Error>> {
        Ok(json(answer)?["results"].as_array().map_or(0, Vec::len))
    };
    let all = get(&app, "/docs/search/en.json?q=monitor").await?;
    assert_eq!(all.status, StatusCode::OK);
    let every = results(&all)?;
    assert_eq!(every, 6, "three pages, each with a section");

    for (limit, expected) in [
        ("abc", every),
        ("0", every),
        ("-3", every),
        ("", every),
        ("Infinity", every),
        ("1000", every),
        ("2.9", 2),
        ("1e0", 1),
        ("0.5", 1),
        ("%204%20", 4),
        ("0x2", 2),
    ] {
        let answer = get(
            &app,
            &format!("/docs/search/en.json?q=monitor&limit={limit}"),
        )
        .await?;
        assert_eq!(answer.status, StatusCode::OK, "limit={limit}");
        assert_eq!(results(&answer)?, expected, "limit={limit}");
    }
    let twice = get(&app, "/docs/search/en.json?q=monitor&limit=1&limit=2").await?;
    assert_eq!(results(&twice)?, every, "two limits are NaN to Number()");

    let two_queries = get(&app, "/docs/search/en.json?q=monitor&q=ping").await?;
    assert_eq!(two_queries.status, StatusCode::OK);
    assert_eq!(
        json(&two_queries)?,
        serde_json::json!({ "query": "", "results": [], "words": [] })
    );
    assert_eq!(
        two_queries.header("cache-control"),
        Some("public, max-age=300")
    );

    // rank() cuts the query to 100 characters first, then trims it.
    let spaced = format!("/docs/search/en.json?q={}monitor", "%20".repeat(100));
    assert_eq!(
        json(&get(&app, &spaced).await?)?,
        serde_json::json!({ "query": "", "results": [], "words": [] })
    );
    Ok(())
}

#[tokio::test]
async fn the_docs_root_and_raw_markdown_pick_a_language_as_node_pick_language() -> TestResult {
    // Index.ts pickLanguage: the URL's language when it is one, else the first
    // Accept-Language entry, in the order written, whose primary subtag is a docs
    // language (q-values are not read), else English.
    let app = router(engine_with(
        nav(),
        &[
            ("en", "introduction/getting-started", GETTING_STARTED),
            (
                "de",
                "introduction/getting-started",
                "# Erste Schritte\n\nWillkommen.\n",
            ),
        ],
    ));
    for (accept, lang) in [
        ("zh-TW,zh;q=0.9", "en"),
        ("es;q=0.1, ja", "es"),
        ("nb-NO, de;q=0.5", "de"),
        ("DE-at", "de"),
        ("*, fr", "fr"),
        (" , ", "en"),
    ] {
        let answer = get_with(&app, "/docs", header::ACCEPT_LANGUAGE, accept).await?;
        assert_eq!(answer.status, StatusCode::FOUND, "{accept}");
        assert_eq!(
            answer.header("location"),
            Some(format!("/docs/{lang}/introduction/getting-started").as_str()),
            "{accept}"
        );
        assert_eq!(answer.header("vary"), Some("Accept-Language"));
    }
    let bare = get(&app, "/docs").await?;
    assert_eq!(
        bare.header("location"),
        Some("/docs/en/introduction/getting-started")
    );

    // /docs/as-markdown/:lang/:category/:page with a name that is no language
    // reads the page in the reader's language, as pickLanguage picks it.
    let german = get_with(
        &app,
        "/docs/as-markdown/xx/introduction/getting-started",
        header::ACCEPT_LANGUAGE,
        "de-DE",
    )
    .await?;
    assert_eq!(german.status, StatusCode::OK);
    assert!(german.body.starts_with("# Erste Schritte"));
    assert_eq!(german.header("x-robots-tag"), Some("noindex"));
    let english = get(&app, "/docs/as-markdown/xx/introduction/getting-started").await?;
    assert_eq!(english.status, StatusCode::OK);
    assert!(english.body.starts_with("# Getting Started"));

    // Four of the old Markdown addresses redirect whatever their first name is
    // (Index.ts does not ask isSupportedDocsLanguage for them); the others do ask.
    for (from, to) in [
        ("ai/sentinel", "ai/ai-sre"),
        ("monitor/snmp-monitor", "monitor/network-device-monitor"),
        ("telemetry/real-user-monitoring", "rum/index"),
        ("incidents/forms", "forms/index"),
    ] {
        let answer = get(&app, &format!("/docs/as-markdown/xx/{from}?a=1")).await?;
        assert_eq!(answer.status, StatusCode::MOVED_PERMANENTLY, "{from}");
        assert_eq!(
            answer.header("location"),
            Some(format!("/docs/as-markdown/xx/{to}?a=1").as_str())
        );
        assert_eq!(answer.header("x-robots-tag"), Some("noindex"));
    }
    let credentials = get(&app, "/docs/as-markdown/xx/runbooks/credentials").await?;
    assert_eq!(credentials.status, StatusCode::NOT_FOUND);
    assert_eq!(credentials.header("x-robots-tag"), Some("noindex"));
    Ok(())
}

#[tokio::test]
async fn feedback_names_a_page_exactly_as_the_nav_writes_it() -> TestResult {
    // DocsFeedback.read: NAV_PAGES.has(page), a case-sensitive match.
    let app = router(engine_with(nav(), &monitor_pages()));
    let wrong_case = post_json(
        &app,
        "/docs/feedback",
        r#"{"page":"Introduction/Getting-Started","isHelpful":true}"#,
    )
    .await?;
    assert_eq!(wrong_case.status, StatusCode::BAD_REQUEST);
    let exact = post_json(
        &app,
        "/docs/feedback",
        r#"{"page":"introduction/getting-started","isHelpful":true}"#,
    )
    .await?;
    assert_eq!(exact.status, StatusCode::NO_CONTENT);
    Ok(())
}

#[tokio::test]
async fn a_report_that_is_none_is_answered_400_with_an_empty_json_object() -> TestResult {
    // Index.ts: `res.status(400).json({})` for whatever DocsFeedback.read or
    // DocsSearchReport.read do not take.
    let app = router(engine_with(nav(), &monitor_pages()));
    for (uri, body) in [
        ("/docs/feedback", r#"{"isHelpful":true}"#),
        (
            "/docs/feedback",
            r#"{"page":"introduction/getting-started"}"#,
        ),
        ("/docs/feedback", r#"{"page":"nope/nope","isHelpful":true}"#),
        (
            "/docs/feedback",
            r#"{"page":"introduction/getting-started","isHelpful":true,"reason":"unclear"}"#,
        ),
        (
            "/docs/feedback",
            r#"{"page":"introduction/getting-started","isHelpful":false,"reason":7}"#,
        ),
        ("/docs/feedback", "[1]"),
        ("/docs/search/found-nothing", r#"{"query":"a"}"#),
        ("/docs/search/found-nothing", r#"{"query":5}"#),
        ("/docs/search/found-nothing", r#"["kubernetes"]"#),
    ] {
        let answer = post_json(&app, uri, body).await?;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{uri} {body}");
        assert_eq!(
            answer.header("content-type"),
            Some("application/json; charset=utf-8"),
            "{uri} {body}"
        );
        assert_eq!(answer.body, "{}");
    }
    Ok(())
}

#[tokio::test]
async fn a_category_opens_its_first_nav_page_of_the_shape_docs_category_page() -> TestResult {
    // Redirects.ts getDocsCategoryFirstPage: only a nav URL that is, lower-cased,
    // exactly /docs/<category>/<page> (no deeper path, no query) names a page.
    let guides = vec![group(
        "Guides",
        "Guides",
        vec![
            link("Deep", "/docs/guides/deep/page", false),
            link("Query", "/docs/guides/second?tab=1", false),
            link("Third", "/DOCS/Guides/Third", false),
        ],
    )];
    let engine = engine_with(guides, &[]);
    assert_eq!(
        engine.first_page_in_category("GUIDES").as_deref(),
        Some("guides/third")
    );
    let app = router(engine);
    let english = get(&app, "/docs/guides?x=1").await?;
    assert_eq!(english.status, StatusCode::MOVED_PERMANENTLY);
    assert_eq!(
        english.header("location"),
        Some("/docs/en/guides/third?x=1")
    );
    let german = get(&app, "/docs/de/Guides").await?;
    assert_eq!(german.header("location"), Some("/docs/de/guides/third"));
    Ok(())
}

#[tokio::test]
async fn docs_addresses_are_read_from_the_raw_path_as_express_reads_them() -> TestResult {
    // Express matches a route on the path as it was sent and decodes each
    // parameter: an old page address keeps its names percent-encoded in the
    // redirect (Redirects.ts: encodeURIComponent), a "%2F" is no new name, and
    // /docs/zh/* keeps the rest of the path as it came (req.path).
    let app = router(engine_with(nav(), &monitor_pages()));
    let accented = get(&app, "/docs/Caf%C3%A9/Page%20One?x=1").await?;
    assert_eq!(accented.status, StatusCode::MOVED_PERMANENTLY);
    assert_eq!(
        accented.header("location"),
        Some("/docs/en/caf%C3%A9/page%20one?x=1")
    );
    let slash = get(&app, "/docs/a%2Fb/c").await?;
    assert_eq!(slash.status, StatusCode::MOVED_PERMANENTLY);
    assert_eq!(slash.header("location"), Some("/docs/en/a%2Fb/c"));
    let chinese = get(&app, "/docs/zh/caf%C3%A9").await?;
    assert_eq!(chinese.header("location"), Some("/docs/zh-CN/caf%C3%A9"));
    // A name that does not decode is refused, as Express refuses it (400).
    let broken = get(&app, "/docs/intro%ZZ/page").await?;
    assert_eq!(broken.status, StatusCode::BAD_REQUEST);
    let broken_markdown = get(&app, "/docs/as-markdown/en/intro%E0%A4/page").await?;
    assert_eq!(broken_markdown.status, StatusCode::BAD_REQUEST);
    assert_eq!(broken_markdown.header("x-robots-tag"), Some("noindex"));

    // A name holding "../" reads no file outside the content folder, though
    // Node's readContent would join it into the path.
    let dir = tempfile::tempdir()?;
    std::fs::create_dir_all(dir.path().join("content/en/introduction"))?;
    std::fs::create_dir_all(dir.path().join("secret"))?;
    std::fs::write(dir.path().join("secret/x.md"), "# Secret\n")?;
    std::fs::write(
        dir.path()
            .join("content/en/introduction/getting-started.md"),
        GETTING_STARTED,
    )?;
    let disk_app = router(DocsEngine::new(
        "https://oneuptime.test",
        nav(),
        DocsContentStore {
            content_root: Some(dir.path().join("content")),
            static_root: None,
            memory_pages: HashMap::new(),
        },
        DocsPlaceholderContext::default(),
        DocsScreenManifest::default(),
        HashMap::new(),
    ));
    let escaped = get(&disk_app, "/docs/as-markdown/en/..%2F..%2Fsecret/x").await?;
    assert_eq!(escaped.status, StatusCode::NOT_FOUND);
    let served = get(
        &disk_app,
        "/docs/as-markdown/en/introduction/getting-started",
    )
    .await?;
    assert_eq!(served.status, StatusCode::OK);
    assert!(served.body.contains("Run the installer."));
    Ok(())
}

fn render(markdown: &str, lang: &str, content_lang: &str) -> String {
    ou_frontend_host::docs::render_docs_markdown(
        markdown,
        lang,
        content_lang,
        &DocsPlaceholderContext::default(),
        &DocsScreenManifest::default(),
        None,
        None,
    )
}

#[tokio::test]
async fn a_heading_s_anchor_is_made_as_markdown_slugify_makes_it() -> TestResult {
    use ou_frontend_host::docs::{read_markdown_headings, slugify_heading};
    // MarkdownSlugify.ts: letters, numbers and marks in any script (a Devanagari
    // virama is a mark), "_", and "-" for each run of white space and hyphens;
    // everything else, a "/" too, is dropped, and so is a variation selector.
    assert_eq!(slugify_heading("स्थिति जाँच"), "स्थिति-जाँच");
    assert_eq!(slugify_heading("Linux/macOS"), "linuxmacos");
    assert_eq!(slugify_heading("\u{26A0}\u{FE0F} Important"), "important");
    assert_eq!(slugify_heading("  a - & -  b_c  "), "a-b_c");
    assert_eq!(slugify_heading("Ⓐ Circled"), "circled");

    // Two headings with the same words share one anchor: neither the renderer
    // nor MarkdownHeadings numbers them.
    let html = render(
        "# Page\n\n## स्थिति जाँच\n\n## Linux/macOS\n\nText.\n\n## Linux/macOS\n",
        "en",
        "en",
    );
    assert!(html.contains(r#"<h2 id="स्थिति-जाँच""#), "{html}");
    assert_eq!(html.matches(r#"<h2 id="linuxmacos""#).count(), 2, "{html}");

    // MarkdownHeadings reads a heading as written: a link is its text, an HTML
    // comment and an entity are nothing.
    let anchors: Vec<String> = read_markdown_headings(
        "## [Retry](/docs/a/b) Policy\n## Retry <!-- b > c --> Again\n## A &copy; B\n## Same\n## Same\n",
    )
    .into_iter()
    .map(|h| h.anchor)
    .collect();
    assert_eq!(
        anchors,
        ["retry-policy", "retry-again", "a-b", "same", "same"]
    );

    // The search's sections are anchored the same way.
    let app = router(engine_with(
        nav(),
        &[(
            "en",
            "monitor/website-monitor",
            "# Website Monitor\n\nWatch.\n\n## Linux/macOS\n\nProbe hosts.\n\n## Linux/macOS\n\nProbe more hosts.\n",
        )],
    ));
    let found = json(&get(&app, "/docs/search/en.json?q=probe").await?)?;
    let urls: Vec<&str> = found["results"]
        .as_array()
        .map(|r| r.iter().filter_map(|h| h["url"].as_str()).collect())
        .unwrap_or_default();
    assert!(
        urls.contains(&"/docs/en/monitor/website-monitor#linuxmacos"),
        "{urls:?}"
    );
    assert!(!urls.iter().any(|u| u.ends_with("-1")), "{urls:?}");
    Ok(())
}

#[tokio::test]
async fn translated_headings_answer_english_anchors_only_for_the_same_shape() -> TestResult {
    use ou_frontend_host::docs::{
        add_english_anchor_aliases, get_english_anchor_aliases, read_markdown_headings,
        DocsAnchorAlias,
    };
    // MarkdownHeadings.ts: a page's shape is each heading's level with the
    // languages of the code samples under it; a stale translation whose samples
    // differ gets no aliases.
    let english = "## Install\n\n```bash\nrun\n```\n\n## Verify\n";
    let stale = "## Installer\n\n```yaml\nrun: x\n```\n\n## Vérifier\n";
    let same = "## Installer\n\n```Bash title\nrun\n```\n\n## Vérifier\n";
    assert!(get_english_anchor_aliases(english, stale).is_empty());
    assert_eq!(get_english_anchor_aliases(english, same).len(), 2);
    assert_eq!(read_markdown_headings(english)[0].code, ["bash"]);

    // A heading is "#" at the line's start, then a space or a tab; a fence
    // closes only with its own character, at least as long as it opened.
    let headings: Vec<String> = read_markdown_headings(
        "  ## Indented\nرایانه\n#\tTabbed\n````\n```\n## Inside\n~~~\n````\n## After\n```\n## Open\n",
    )
    .into_iter()
    .map(|h| h.anchor)
    .collect();
    assert_eq!(headings, ["tabbed", "after"]);

    // AnchorAliases.ts: a heading takes the next alias with its anchor, the one
    // after it next time, even when that alias has no English anchor.
    let aliases = [
        DocsAnchorAlias {
            anchor: "a".to_string(),
            english_anchor: String::new(),
        },
        DocsAnchorAlias {
            anchor: "a".to_string(),
            english_anchor: "x".to_string(),
        },
    ];
    let html = add_english_anchor_aliases(
        r#"<h2 id="a" class="docs-heading docs-h2">A</h2><h2 id="a" class="docs-heading docs-h2">A</h2>"#,
        &aliases,
    );
    assert_eq!(
        html,
        r#"<h2 id="a" class="docs-heading docs-h2">A</h2><h2 id="a" data-english-anchor="x" class="docs-heading docs-h2"><span id="x" class="docs-heading__alias" aria-hidden="true"></span>A</h2>"#
    );
    Ok(())
}

#[tokio::test]
async fn a_heading_is_drawn_as_the_docs_renderer_draws_it() -> TestResult {
    // Markdown.ts renderer.heading: the heading's inline Markdown in a
    // docs-heading__text span, and a "#" link to its anchor on h2 to h4.
    let html = render(
        "# Page\n\n## The *real* [guide](/docs/monitor/api-monitor) `code`\n\n##### Small\n",
        "de",
        "de",
    );
    assert!(
        html.contains(concat!(
            r#"<h2 id="the-real-guide-code" class="docs-heading docs-h2"><span class="docs-heading__text">"#,
            r#"The <em>real</em> <a href="/docs/de/monitor/api-monitor">guide</a> <code>code</code></span>"#,
            r##"<a class="docs-anchor" href="#the-real-guide-code" aria-hidden="true" tabindex="-1">#</a></h2>"##
        )),
        "{html}"
    );
    assert!(
        html.contains(r#"<h5 id="small" class="docs-heading docs-h5"><span class="docs-heading__text">Small</span></h5>"#),
        "{html}"
    );
    Ok(())
}

#[tokio::test]
async fn a_link_to_a_docs_page_stays_in_the_reader_s_language_as_render_ts_keeps_it() -> TestResult
{
    use ou_frontend_host::docs::localize_docs_href;
    // Render.ts parseDocsPageHref: /docs/<name>/<name>, a "/" after it and a ?query
    // or #anchor allowed, each name letters, digits and "-" from a letter or digit,
    // the first neither a language nor a file the docs serve. Nothing else moves.
    for (href, localized) in [
        ("/docs/monitor/api-monitor", "/docs/fr/monitor/api-monitor"),
        ("/docs/monitor/api-monitor/", "/docs/fr/monitor/api-monitor"),
        (
            "/docs/Monitor/API-Monitor/?x=1#y",
            "/docs/fr/Monitor/API-Monitor?x=1#y",
        ),
        ("/docs//monitor//api-monitor", "/docs//monitor//api-monitor"),
        ("/docs/foo_bar/page", "/docs/foo_bar/page"),
        ("/docs/-x/page", "/docs/-x/page"),
        (
            "/docs/monitor/api-monitor/extra",
            "/docs/monitor/api-monitor/extra",
        ),
        ("/docs/de/monitor", "/docs/de/monitor"),
        ("/docs/Static/x", "/docs/Static/x"),
        ("/docs/as-markdown/x", "/docs/as-markdown/x"),
        ("/docs/monitor", "/docs/monitor"),
    ] {
        assert_eq!(localize_docs_href(href, "fr"), localized, "{href}");
    }
    assert_eq!(
        localize_docs_href("/docs/monitor/api-monitor", "xx"),
        "/docs/en/monitor/api-monitor"
    );
    Ok(())
}

#[tokio::test]
async fn terraform_placeholders_read_the_version_as_placeholders_ts_reads_it() -> TestResult {
    // Placeholders.ts: the major version is MAJOR_VERSION_PATTERN's,
    // `^v?(\d+)\.\d+`, so a pre-release has one; with none it is "N" and the
    // constraint ">= 1.0". The matching constraint names a release x.y.z only.
    let tokens = "{{TERRAFORM_PROVIDER_VERSION}}|{{TERRAFORM_PROVIDER_MAJOR}}|{{TERRAFORM_PROVIDER_MATCHING}}";
    for (version, rendered) in [
        ("18.7.0", "~> 18.0|18|>= 18.0, <= 18.7.0"),
        ("v18.7.0", "~> 18.0|18|>= 18.0, <= 18.7.0"),
        ("18.7.0-beta.1", "~> 18.0|18|~> 18.0"),
        ("v19.2", "~> 19.0|19|~> 19.0"),
        ("1.0.0", "~> 1.0|1|~> 1.0"),
        ("unknown", ">= 1.0|N|>= 1.0"),
        ("18.", ">= 1.0|N|>= 1.0"),
    ] {
        let context = DocsPlaceholderContext {
            app_version: version.to_string(),
            ..DocsPlaceholderContext::default()
        };
        assert_eq!(context.render_placeholders(tokens), rendered, "{version}");
    }
    Ok(())
}

#[tokio::test]
async fn llms_txt_and_llms_full_txt_are_written_as_llms_txt_ts_writes_them() -> TestResult {
    // LlmsTxt.ts: an index by section, then group, of every page's Markdown and
    // HTML addresses (a link off the site as it is), and every English page in
    // one file, each under its nav title and its source address.
    let app = router(engine_with(nav(), &monitor_pages()));
    let index = get(&app, "/docs/llms.txt").await?;
    assert_eq!(index.status, StatusCode::OK);
    assert_eq!(
        index.header("content-type"),
        Some("text/plain; charset=utf-8")
    );
    assert_eq!(index.header("cache-control"), Some("public, max-age=600"));
    let page = |path: &str, title: &str| {
        format!("- [{title}](https://oneuptime.test/docs/as-markdown/en/{path}): raw markdown (HTML version: https://oneuptime.test/docs/en/{path})")
    };
    let expected = [
        "# OneUptime Documentation".to_string(),
        String::new(),
        "> OneUptime is an open-source observability platform: uptime monitoring, status pages, incident management, on-call, logs, metrics, traces, and dashboards.".to_string(),
        String::new(),
        "Every documentation page is available as raw markdown (linked below — best for LLMs) and as an HTML page. The complete documentation concatenated into a single file is available at https://oneuptime.test/docs/llms-full.txt".to_string(),
        String::new(),
        "## Get Started".to_string(),
        String::new(),
        "### Introduction".to_string(),
        String::new(),
        page("introduction/getting-started", "Getting Started"),
        page("introduction/glossary", "Glossary"),
        String::new(),
        "### Community".to_string(),
        String::new(),
        "- [GitHub](https://github.com/OneUptime/oneuptime)".to_string(),
        String::new(),
        "## Monitoring".to_string(),
        String::new(),
        "### Monitor".to_string(),
        String::new(),
        page("monitor/website-monitor", "Website Monitor"),
        page("monitor/api-monitor", "API Monitor"),
        page("monitor/ping-monitor", "Ping Monitor"),
        String::new(),
    ]
    .join("\n");
    assert_eq!(index.body, expected);

    let full = get(&app, "/docs/llms-full.txt").await?;
    assert_eq!(full.status, StatusCode::OK);
    let source = |path: &str, title: &str, markdown: &str| {
        format!(
            "---\n# {title}\nSource: https://oneuptime.test/docs/en/{path}\n\n{}\n",
            markdown.trim()
        )
    };
    let expected_full = [
        "# OneUptime Documentation\n\n> Complete OneUptime documentation as a single file. A per-page index is available at https://oneuptime.test/docs/llms.txt\n".to_string(),
        source("introduction/getting-started", "Getting Started", GETTING_STARTED),
        source("monitor/website-monitor", "Website Monitor", WEBSITE_MONITOR),
        source("monitor/api-monitor", "API Monitor", API_MONITOR),
        source("monitor/ping-monitor", "Ping Monitor", PING_MONITOR),
    ]
    .join("\n");
    assert_eq!(full.body, expected_full);
    Ok(())
}

#[tokio::test]
async fn a_french_page_keeps_its_marks_with_their_words_outside_code_and_tags() -> TestResult {
    use ou_frontend_host::docs::apply_french_nbsp_in_html;
    // NoBreakSpaces.ts withFrenchSpacingInHtml: a narrow no-break space before
    // ; ! and ?, a no-break space before : and » and after «, in the text only:
    // never in a tag, code or preformatted text. A "<" that no ">" closes is no
    // tag, so the text after it is set too.
    assert_eq!(
        apply_french_nbsp_in_html(
            r#"<p title="a : b">Vraiment ? Oui ; « Salut » : fin !</p><code>x : y</code><pre><code>a ; b</code></pre>"#
        ),
        "<p title=\"a : b\">Vraiment\u{202F}? Oui\u{202F}; «\u{A0}Salut\u{A0}»\u{A0}: fin\u{202F}!</p><code>x : y</code><pre><code>a ; b</code></pre>"
    );
    assert_eq!(
        apply_french_nbsp_in_html("deux < trois ?"),
        "deux < trois\u{202F}?"
    );
    assert_eq!(
        apply_french_nbsp_in_html("é <b>gras</b> !"),
        "é <b>gras</b>\u{202F}!"
    );
    Ok(())
}

fn screens() -> DocsScreenManifest {
    use ou_frontend_host::docs::ScreenAsset;
    let mut manifest = DocsScreenManifest::default();
    manifest.shots.insert(
        "monitor-page".to_string(),
        HashMap::from([
            (
                "en".to_string(),
                ScreenAsset {
                    src: "/docs/static/images/screens/en/monitor-page.webp".to_string(),
                    width: 1200,
                    height: 800,
                },
            ),
            (
                "de".to_string(),
                ScreenAsset {
                    src: "/docs/static/images/screens/de/monitor-page.webp".to_string(),
                    width: 1200,
                    height: 810,
                },
            ),
        ]),
    );
    manifest
}

#[tokio::test]
async fn raw_markdown_points_a_screen_address_at_its_picture_as_with_screen_addresses() -> TestResult
{
    use ou_frontend_host::docs::expand_screen_addresses_in_markdown;
    // DocsScreenFiles.ts withScreenAddresses: `](` then white space, `screen:` and a
    // shot's name becomes `](` and the picture's address in the page's language (the
    // English one when the shot is not drawn in it); the rest of the image - its
    // title - stays, and a shot with no picture keeps the address it has.
    let manifest = screens();
    assert_eq!(
        expand_screen_addresses_in_markdown(
            "![Page](screen:monitor-page \"The page\") and ![Again]( screen:monitor-page)",
            "fr",
            &manifest,
        ),
        "![Page](/docs/static/images/screens/en/monitor-page.webp \"The page\") and ![Again](/docs/static/images/screens/en/monitor-page.webp)"
    );
    assert_eq!(
        expand_screen_addresses_in_markdown("![Seite](screen:monitor-page)", "de", &manifest),
        "![Seite](/docs/static/images/screens/de/monitor-page.webp)"
    );
    for kept in [
        "![Gone](screen:no-such-shot)",
        "Write (screen:monitor-page) in prose.",
        "![Open](screen:monitor-page",
        "![Upper](screen:Monitor-Page)",
        "[日本語](日本語)",
    ] {
        let expected = if kept == "![Open](screen:monitor-page" {
            "![Open](/docs/static/images/screens/en/monitor-page.webp"
        } else {
            kept
        };
        assert_eq!(
            expand_screen_addresses_in_markdown(kept, "en", &manifest),
            expected,
            "{kept}"
        );
    }
    Ok(())
}
