//! The `/docs` engine (`src/docs.rs`) held to the Node docs server it ports,
//! `packages/App/FeatureSet/Docs`: its routes, redirects, pages, Markdown,
//! search and reports, each as Node answers it.

// UX rule: Docs/ux/README.md#asking-people

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::routing::post as axum_post;
use axum::{Json, Router};
use http_body_util::BodyExt;
use ou_config::EnvSource;
use ou_frontend_host::docs::analytics::to_product_event_token;
use ou_frontend_host::docs::extensions::{
    build_runtime_placeholder_context, docs_safe_url, docs_tab_key,
    load_glossaries_from_content_root, load_screen_manifest_from_static_root,
    parse_glossary_entries, render_docs_callout, render_docs_markdown_extensions,
    resolve_runtime_app_version,
};
use ou_frontend_host::docs::feedback_store::PgDocsFeedbackStore;
use ou_frontend_host::docs::{
    apply_french_nbsp_in_html, load_docs_locales, render_docs_markdown, scrub_search_query_pii,
    DocsAnalyticsEvent, DocsAnalyticsSink, DocsContentStore, DocsEdition, DocsEngine,
    DocsFeedbackAnswer, DocsLocaleStrings, DocsNavGroup, DocsNavLink, DocsPlaceholderContext,
    DocsScreenManifest, PostHogDocsAnalyticsSink, DOCS_FEEDBACK_GIVEN_EVENT,
    DOCS_SEARCH_FOUND_NOTHING_EVENT,
};
use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::future::IntoFuture;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tower::ServiceExt;
use uuid::Uuid;

#[derive(Default)]
struct RecordingAnalyticsSink {
    events: Mutex<Vec<DocsAnalyticsEvent>>,
}

#[async_trait]
impl DocsAnalyticsSink for RecordingAnalyticsSink {
    async fn capture(&self, event: DocsAnalyticsEvent) {
        self.events.lock().push(event);
    }
}

struct CountingAnalyticsSink {
    count: AtomicUsize,
}

#[async_trait]
impl DocsAnalyticsSink for CountingAnalyticsSink {
    async fn capture(&self, _event: DocsAnalyticsEvent) {
        self.count.fetch_add(1, Ordering::Relaxed);
    }
}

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

/// The English strings the nav's titles and the pages' words are read from, as
/// `Docs/Locales/en.json` holds them.
fn english() -> ou_frontend_host::docs::DocsLocaleStrings {
    let own = |names: &[&str]| -> HashMap<String, String> {
        names
            .iter()
            .map(|name| (name.to_string(), name.to_string()))
            .collect()
    };
    ou_frontend_host::docs::DocsLocaleStrings {
        ui: HashMap::from([
            ("metaTitleSuffix".to_string(), "OneUptime Docs".to_string()),
            ("notFoundTitle".to_string(), "Page not found".to_string()),
        ]),
        nav_sections: own(&["Get Started", "Monitoring"]),
        nav_groups: own(&["Introduction", "Monitor", "Probes", "Community"]),
        nav_links: own(&[
            "Getting Started",
            "Glossary",
            "Website Monitor",
            "API Monitor",
            "Ping Monitor",
            "GitHub",
        ]),
    }
}

/// A card shows by its icon where it goes, as the nav's groups do (#20447).
#[tokio::test]
async fn a_card_has_the_icon_of_where_it_goes() -> TestResult {
    use ou_frontend_host::docs::views::{docs_nav_icon, DOCS_DEFAULT_ICON};
    let page = "# Getting Started\n\nWhat OneUptime is.\n\n:::cards\n\
                - [Website](/docs/monitor/website-monitor#set-it-up): Is it up?\n\
                - [Port](/docs/monitor/port-monitor): No page of the nav, in its category.\n\
                - [Paging](/docs/guides/paging): A guide has the icon of its topic.\n\
                - [Set it up](#set-it-up): Further down.\n\
                - [GitHub](https://github.com/OneUptime/oneuptime): The source code.\n\
                - [Sign up](/accounts/register): Not a page of the docs.\n\
                - No link at all.\n:::\n\n## Set it up\n\nDone.\n";
    let key = "introduction/getting-started";
    let engine = engine_with(nav(), &[("en", key, page), ("de", key, page)]);
    for lang in ["en", "de"] {
        let html = engine.render_html_page(lang, key, None).await;
        let html = html.ok_or("no page")?;
        let icons: Vec<&str> = html
            .split(r#"<span class="docs-card__icon" aria-hidden="true">"#)
            .skip(1)
            .filter_map(|card| card.split_once("</svg></span>")?.0.split_once('>'))
            .map(|(_, icon)| icon)
            .collect();
        let [website, port, paging, section, github, sign_up, no_link] = icons[..] else {
            return Err(format!("{lang}: {icons:?}").into());
        };
        assert_eq!(website, docs_nav_icon("Monitor"), "{lang}");
        assert_eq!(port, docs_nav_icon("Monitor"), "{lang}");
        assert_eq!(paging, docs_nav_icon("On-Call"), "{lang}");
        assert!(section.contains("M7 20l4-16"), "{lang}: {section}");
        assert!(github.contains("M10 6H6a2"), "{lang}: {github}");
        assert_eq!(sign_up, DOCS_DEFAULT_ICON, "{lang}");
        assert_eq!(no_link, DOCS_DEFAULT_ICON, "{lang}");
    }
    Ok(())
}

/// A search engine and a link's preview show what the page says of itself (#20448).
#[tokio::test]
async fn a_page_is_described_by_its_first_paragraph() -> TestResult {
    let described = "# Website Monitor\n\nChecks a **website** & its \
                     [certificate](/docs/monitor/ssl-certificate-monitor).\n\nMore.\n";
    let pages = [
        ("en", "monitor/website-monitor", described),
        ("en", "monitor/api-monitor", "# API Monitor\n"),
    ];
    let words = "The documentation of OneUptime.".to_string();
    let mut english = english();
    english.ui.insert("metaDescription".to_string(), words);
    let engine = engine_in(HashMap::from([("en".to_string(), english)]), nav(), &pages);
    for (page, description) in [
        (pages[0].1, "Checks a website &amp; its certificate."),
        (pages[1].1, "The documentation of OneUptime."),
    ] {
        let html = engine.render_html_page("en", page, None).await;
        let html = html.ok_or("no page")?;
        for name in [r#"name="description""#, r#"property="og:description""#] {
            let meta = format!(r#"<meta {name} content="{description}">"#);
            assert!(html.contains(&meta), "{page}: {meta}");
        }
    }
    Ok(())
}

/// French writes a space before `?` and `:` that no line breaks at, in the page's frame as in its
/// text (#20447).
#[test]
fn a_french_label_keeps_its_mark_beside_its_last_word() {
    let locale = |question: &str| ou_frontend_host::docs::DocsLocaleStrings {
        ui: HashMap::from([("feedbackQuestion".to_string(), question.to_string())]),
        ..ou_frontend_host::docs::DocsLocaleStrings::default()
    };
    let locales = HashMap::from([
        ("en".to_string(), locale("Was this page helpful ?")),
        ("fr".to_string(), locale("Cette page est-elle utile ?")),
        ("de".to_string(), locale("War diese Seite hilfreich ?")),
    ]);
    for (lang, words) in [
        ("fr", "Cette page est-elle utile\u{202F}?"),
        ("de", "War diese Seite hilfreich ?"),
        ("es", "Was this page helpful ?"),
    ] {
        let key = "ui.feedbackQuestion";
        let translated = ou_frontend_host::docs::views::translate(&locales, lang, key);
        assert_eq!(translated, words, "{lang}");
    }
}

/// An engine over `pages` (`(lang, "category/page", markdown)`), kept in memory.
fn engine_with(nav: Vec<DocsNavGroup>, pages: &[(&str, &str, &str)]) -> DocsEngine {
    engine_in(HashMap::new(), nav, pages)
}

/// [`engine_with`], in the words of `locales`.
fn engine_in(
    locales: HashMap<String, ou_frontend_host::docs::DocsLocaleStrings>,
    nav: Vec<DocsNavGroup>,
    pages: &[(&str, &str, &str)],
) -> DocsEngine {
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
        locales,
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
        .render_html_page("en", "drafts/unlisted", None)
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
            Some(format!("/docs/as-markdown/xx/{to}").as_str())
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
            r#"The <em>real</em> <a class="docs-link" href="/docs/de/monitor/api-monitor">guide</a> <code class="docs-code-inline">code</code></span>"#,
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

async fn post_raw(
    app: &Router,
    uri: &str,
    gzip: bool,
    body: Vec<u8>,
) -> Result<Answer, Box<dyn std::error::Error>> {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json");
    if gzip {
        request = request.header(header::CONTENT_ENCODING, "gzip");
    }
    send(app, request.body(Body::from(body))?).await
}

fn gzip(bytes: &[u8]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    use std::io::Write;
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(bytes)?;
    Ok(encoder.finish()?)
}

#[tokio::test]
async fn negotiate_docs_language_reads_accept_language_as_reader_language_ts() -> TestResult {
    use ou_frontend_host::docs::negotiate_docs_language;
    // ReaderLanguage.ts getReaderLanguageFromAcceptLanguage, which the API
    // reference reads the header with: most wanted first, in the order written
    // when two are wanted as much; "*", a tag weighted 0 and a tag OneUptime
    // does not write in are passed over.
    assert_eq!(
        negotiate_docs_language(Some("*, de;q=0, fr;level=1;q=0.4, ja;q=0.6, ko;q")),
        "ko"
    );
    assert_eq!(negotiate_docs_language(Some("fr;q=0.5, it;q=0.5")), "fr");
    assert_eq!(negotiate_docs_language(Some("xx, yy;q=0.5")), "en");
    assert_eq!(
        negotiate_docs_language(Some("x-klingon;q=1, nn;q=0.2")),
        "no"
    );
    Ok(())
}

#[tokio::test]
async fn each_docs_address_is_answered_as_index_ts_routes_it() -> TestResult {
    let app = router(engine_with(nav(), &monitor_pages()));

    // /docs/:lang opens its getting-started page (a temporary redirect, no query).
    let french = get(&app, "/docs/fr?x=1").await?;
    assert_eq!(french.status, StatusCode::FOUND);
    assert_eq!(
        french.header("location"),
        Some("/docs/fr/introduction/getting-started")
    );
    // Any other single name, and a language with a name that is no category, is
    // the docs' 404 page, in that language.
    let nothing = get(&app, "/docs/nothing").await?;
    assert_eq!(nothing.status, StatusCode::NOT_FOUND);
    assert_eq!(
        nothing.header("content-type"),
        Some("text/html; charset=utf-8")
    );
    assert!(nothing
        .body
        .contains(r#"<html lang="en" dir="ltr" class="h-full antialiased">"#));
    let persian = get(&app, "/docs/fa/nothing").await?;
    assert_eq!(persian.status, StatusCode::NOT_FOUND);
    assert!(persian
        .body
        .contains(r#"<html lang="fa" dir="rtl" class="h-full antialiased">"#));
    // Old two-name addresses that were never pages (a file the docs serve, a step
    // up), four names, and three without a language are no docs page: Node hands
    // them on (next()) to the App's other routes, which answer 404; here the docs
    // answer them 404 themselves.
    for path in [
        "/docs/Static/x",
        "/docs/x/..",
        "/docs/./x",
        "/docs/en/a/b/c",
        "/docs/xx/monitor/api-monitor",
    ] {
        assert_eq!(
            get(&app, path).await?.status,
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }

    // The Markdown without a language is the English page; any other number of
    // names is no route of Node's, and every answer under /docs/as-markdown says
    // no search engine is to keep it.
    let legacy = get(&app, "/docs/as-markdown/Monitor/API-Monitor").await?;
    assert_eq!(legacy.status, StatusCode::OK);
    assert_eq!(
        legacy.header("content-type"),
        Some("text/markdown; charset=utf-8")
    );
    assert_eq!(legacy.header("x-robots-tag"), Some("noindex"));
    assert_eq!(legacy.body, API_MONITOR);
    for path in ["/docs/as-markdown/monitor", "/docs/as-markdown/en/a/b/c"] {
        let answer = get(&app, path).await?;
        assert_eq!(answer.status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(answer.header("x-robots-tag"), Some("noindex"), "{path}");
    }

    // The JSON routes are /<route>/<lang>.json: a language the docs do not have
    // is a 404 with an empty answer.
    let outline_xx = get(&app, "/docs/search-index/xx.json").await?;
    assert_eq!(outline_xx.status, StatusCode::NOT_FOUND);
    assert_eq!(json(&outline_xx)?, serde_json::json!([]));
    let glossary_xx = get(&app, "/docs/glossary/xx.json").await?;
    assert_eq!(glossary_xx.status, StatusCode::NOT_FOUND);
    assert_eq!(
        json(&glossary_xx)?,
        serde_json::json!({ "lang": "xx", "entries": [] })
    );
    let search_xx = get(&app, "/docs/search/xx.json?q=monitor").await?;
    assert_eq!(search_xx.status, StatusCode::NOT_FOUND);
    assert_eq!(
        search_xx.header("content-type"),
        Some("application/json; charset=utf-8")
    );

    // The outline: each nav page's title, group, address, summary and headings, under the names
    // tools read them by. (Without the docs' strings, a title is its key.)
    let outline = get(&app, "/docs/search-index/de.json").await?;
    assert_eq!(outline.status, StatusCode::OK);
    assert_eq!(outline.header("cache-control"), Some("public, max-age=600"));
    let entries = json(&outline)?;
    assert_eq!(entries.as_array().map(Vec::len), Some(6));
    assert_eq!(
        entries[2],
        serde_json::json!({
            "t": "navLinks.Website Monitor",
            "c": "navGroups.Monitor",
            "u": "/docs/de/monitor/website-monitor",
            "d": "Watch a website.",
            "h": [{ "t": "Monitor Settings", "a": "monitor-settings" }],
        })
    );

    // Other keys of a search address are not read; a limit Number() cannot read
    // is the default.
    for query in [
        "q=monitor&utm=1",
        "q=monitor&limit=0xZZ",
        "q=monitor&limit=-Infinity",
    ] {
        let answer = get(&app, &format!("/docs/search/en.json?{query}")).await?;
        assert_eq!(answer.status, StatusCode::OK, "{query}");
        assert_eq!(json(&answer)?["results"].as_array().map(Vec::len), Some(6));
    }
    Ok(())
}

/// The docs answers a server kept, oldest first: page, topic, yes or no, reason and version.
async fn kept_answers(
    pool: &sqlx::PgPool,
) -> Result<Vec<(String, String, bool, Option<String>, String)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "page", "topic", "isPositive", "reason", "productVersion" FROM "ProductFeedback"
           WHERE "kind" = 'docs_page' ORDER BY "createdAt", "isPositive""#,
    )
    .fetch_all(pool)
    .await
}

async fn keep_docs_feedback(pool: &sqlx::PgPool, kept: bool) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "keepDocsFeedback" = $1
           WHERE _id = '00000000-0000-0000-0000-000000000000'"#,
    )
    .bind(kept)
    .execute(pool)
    .await?;
    Ok(())
}

/// "Was this page helpful?" is kept for this server's admins, as Node's docs server kept it
/// (`DocsFeedbackStore`, #7209): a `docs_page` row of `ProductFeedback` for Admin Dashboard >
/// Feedback, only while a master admin keeps them, and the page says so before anyone answers.
#[tokio::test]
async fn docs_answers_are_kept_for_the_servers_admins_while_a_master_admin_keeps_them() -> TestResult
{
    use ou_frontend_host::docs::feedback_store::PgDocsFeedbackStore;
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let answers = [
        r#"{"page":"monitor/api-monitor","isHelpful":false,"reason":"missing","language":"de"}"#,
        r#"{"page":"monitor/api-monitor","isHelpful":true,"reason":null,"language":"xx"}"#,
    ];

    // Off, as it is by default: the page asks without saying where answers go, and an answer
    // posted anyway is kept nowhere.
    keep_docs_feedback(&pool, false).await?;
    let app = router(
        engine_with(nav(), &monitor_pages())
            .with_feedback_store(PgDocsFeedbackStore::new(pool.clone(), "14.0.108")),
    );
    let page = get(&app, "/docs/en/monitor/api-monitor").await?;
    assert!(page.body.contains(r#"data-feedback-mode="local""#));
    let posted = post_json(&app, "/docs/feedback", answers[0]).await?;
    assert_eq!(posted.status, StatusCode::NO_CONTENT);
    assert!(kept_answers(&pool).await?.is_empty());

    // On: the page says the answers go to this server's admins, and each is kept with its page,
    // its language (English for one the docs do not have), yes or no, a no's reason and the
    // release.
    keep_docs_feedback(&pool, true).await?;
    let store = PgDocsFeedbackStore::new(pool.clone(), "14.0.108");
    let app = router(engine_with(nav(), &monitor_pages()).with_feedback_store(store));
    let page = get(&app, "/docs/en/monitor/api-monitor").await?;
    assert!(page.body.contains(r#"data-feedback-mode="keep""#));
    assert!(page.body.contains("data-feedback-where"));
    for answer in answers {
        let posted = post_json(&app, "/docs/feedback", answer).await?;
        assert_eq!(posted.status, StatusCode::NO_CONTENT);
    }
    let wrong = post_json(
        &app,
        "/docs/feedback",
        r#"{"page":"monitor/api-monitor","isHelpful":true,"reason":"missing"}"#,
    )
    .await?;
    assert_eq!(wrong.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        kept_answers(&pool).await?,
        [
            (
                "/docs/de/monitor/api-monitor".to_string(),
                "monitor/api-monitor".to_string(),
                false,
                Some("missing".to_string()),
                "14.0.108".to_string()
            ),
            (
                "/docs/en/monitor/api-monitor".to_string(),
                "monitor/api-monitor".to_string(),
                true,
                None,
                "14.0.108".to_string()
            ),
        ]
    );

    // Where product analytics is set up the page sends, with consent, and the server still keeps
    // what it was sent; a release that is not one is kept as none.
    let mut engine = engine_with(nav(), &monitor_pages())
        .with_feedback_store(PgDocsFeedbackStore::new(pool.clone(), "unknown"));
    engine.analytics_configured = true;
    engine.feedback_mode = "send".to_string();
    let app = router(engine);
    let page = get(&app, "/docs/en/monitor/api-monitor").await?;
    assert!(page.body.contains(r#"data-feedback-mode="send""#));
    post_json(
        &app,
        "/docs/feedback",
        r#"{"page":"monitor/website-monitor","isHelpful":false,"language":"en"}"#,
    )
    .await?;
    let kept = kept_answers(&pool).await?;
    assert_eq!(kept.len(), 3);
    assert_eq!(
        kept[2],
        (
            "/docs/en/monitor/website-monitor".to_string(),
            "monitor/website-monitor".to_string(),
            false,
            None,
            String::new()
        )
    );
    Ok(())
}

#[tokio::test]
async fn reports_are_taken_as_docs_feedback_and_docs_search_report_take_them() -> TestResult {
    let sink = Arc::new(RecordingAnalyticsSink::default());
    let engine = Arc::new(
        engine_with(nav(), &monitor_pages())
            .with_edition(DocsEdition::Cloud)
            .with_analytics_sink(Arc::clone(&sink) as Arc<dyn DocsAnalyticsSink>),
    );
    let app = Arc::clone(&engine).into_router();

    // A no with one of the reasons, read in German; a yes in a language the docs
    // do not have, which is English.
    let no = post_json(
        &app,
        "/docs/feedback",
        r#"{"page":"monitor/api-monitor","isHelpful":false,"reason":"missing","language":"de"}"#,
    )
    .await?;
    assert_eq!(no.status, StatusCode::NO_CONTENT);
    let yes = post_raw(
        &app,
        "/docs/feedback",
        true,
        gzip(br#"{"page":"monitor/api-monitor","isHelpful":true,"reason":null,"language":"xx"}"#)?,
    )
    .await?;
    assert_eq!(yes.status, StatusCode::NO_CONTENT);
    let wrong_reason = post_json(
        &app,
        "/docs/feedback",
        r#"{"page":"monitor/api-monitor","isHelpful":false,"reason":"boring"}"#,
    )
    .await?;
    assert_eq!(wrong_reason.status, StatusCode::BAD_REQUEST);

    // A search that found nothing, trimmed, in French; and one in no language.
    let report = post_json(
        &app,
        "/docs/search/found-nothing",
        r#"{"query":"  kubernetes  ","language":"fr"}"#,
    )
    .await?;
    assert_eq!(report.status, StatusCode::NO_CONTENT);
    let english = post_json(&app, "/docs/search/found-nothing", r#"{"query":"helm"}"#).await?;
    assert_eq!(english.status, StatusCode::NO_CONTENT);
    let recorded = sink.events.lock().clone();
    assert_eq!(recorded.len(), 4);
    assert_eq!(recorded[0].event, DOCS_FEEDBACK_GIVEN_EVENT);
    assert_eq!(recorded[0].properties["page"], "monitor/api-monitor");
    assert_eq!(recorded[0].properties["is_helpful"], false);
    assert_eq!(recorded[0].properties["reason"], "missing");
    assert_eq!(recorded[0].properties["language"], "de");
    assert_eq!(recorded[1].event, DOCS_FEEDBACK_GIVEN_EVENT);
    assert_eq!(recorded[1].properties["is_helpful"], true);
    assert!(recorded[1].properties.get("reason").is_none());
    assert_eq!(recorded[1].properties["language"], "en");
    assert_eq!(recorded[2].event, DOCS_SEARCH_FOUND_NOTHING_EVENT);
    assert_eq!(recorded[2].properties["query"], "kubernetes");
    assert_eq!(recorded[2].properties["query_length"], 10);
    assert_eq!(recorded[2].properties["language"], "fr");
    assert_eq!(recorded[3].event, DOCS_SEARCH_FOUND_NOTHING_EVENT);
    assert_eq!(recorded[3].properties["query"], "helm");
    assert_eq!(recorded[3].properties["query_length"], 4);
    assert_eq!(recorded[3].properties["language"], "en");

    // At most 2 KiB, sent and inflated (413); a body that does not inflate or
    // parse is refused (400).
    let big = format!(r#"{{"query":"{}"}}"#, "a".repeat(3000));
    for uri in ["/docs/feedback", "/docs/search/found-nothing"] {
        let too_large = post_raw(&app, uri, false, big.clone().into_bytes()).await?;
        assert_eq!(too_large.status, StatusCode::PAYLOAD_TOO_LARGE, "{uri}");
        assert_eq!(too_large.body, "{}");
        let inflated = post_raw(&app, uri, true, gzip(big.as_bytes())?).await?;
        assert_eq!(inflated.status, StatusCode::PAYLOAD_TOO_LARGE, "{uri}");
        let not_gzip = post_raw(&app, uri, true, b"plain".to_vec()).await?;
        assert_eq!(not_gzip.status, StatusCode::BAD_REQUEST, "{uri}");
        let not_json = post_raw(&app, uri, false, b"not json".to_vec()).await?;
        assert_eq!(not_json.status, StatusCode::BAD_REQUEST, "{uri}");
    }
    assert_eq!(sink.events.lock().len(), 4);

    // Where no analytics is set up, an answer is taken and dropped.
    let quiet = router(engine_with(nav(), &monitor_pages()));
    let dropped = post_json(&quiet, "/docs/search/found-nothing", r#"{"query":"helm"}"#).await?;
    assert_eq!(dropped.status, StatusCode::NO_CONTENT);
    Ok(())
}

#[tokio::test]
async fn a_page_is_drawn_in_its_language_with_the_english_copy_where_none() -> TestResult {
    use ou_frontend_host::docs::DocsLocaleStrings;
    let dir = tempfile::tempdir()?;
    std::fs::create_dir_all(dir.path().join("en/introduction"))?;
    std::fs::create_dir_all(dir.path().join("en/monitor"))?;
    std::fs::write(
        dir.path().join("en/introduction/getting-started.md"),
        GETTING_STARTED,
    )?;
    std::fs::write(dir.path().join("en/monitor/api-monitor.md"), API_MONITOR)?;
    let german = DocsLocaleStrings {
        nav_groups: HashMap::from([("Introduction".to_string(), "Einführung".to_string())]),
        nav_links: HashMap::from([("Getting Started".to_string(), "Erste Schritte".to_string())]),
        ..DocsLocaleStrings::default()
    };
    let engine = DocsEngine::new(
        "https://oneuptime.test/",
        nav(),
        DocsContentStore {
            content_root: Some(dir.path().to_path_buf()),
            static_root: None,
            memory_pages: HashMap::from([(
                ("de".to_string(), "introduction/getting-started".to_string()),
                "# Erste Schritte\n\nWillkommen.\n\n## Installieren\n\nDen Installer starten.\n"
                    .to_string(),
            )]),
        },
        DocsPlaceholderContext::default(),
        DocsScreenManifest::default(),
        HashMap::from([("en".to_string(), english()), ("de".to_string(), german)]),
    );
    assert_eq!(
        format!("{engine:?}"),
        r#"DocsEngine { public_origin: "https://oneuptime.test", nav_groups: 3, feedback_mode: "local" }"#
    );

    // A page with no German copy: the English one, marked as English, its
    // canonical address the English page's; the nav in German.
    let fallback = engine
        .render_html_page("de", "monitor/api-monitor", None)
        .await
        .ok_or("api monitor")?;
    assert!(fallback.contains(r#"<html lang="de" dir="ltr" class="h-full antialiased">"#));
    assert!(fallback.contains(r#"id="docs-content" lang="en" dir="ltr">"#));
    assert!(fallback.contains(
        r#"<link rel="canonical" href="https://oneuptime.test/docs/en/monitor/api-monitor">"#
    ));
    // Written in English alone: no translated addresses.
    assert!(!fallback.contains("hreflang"));
    assert!(fallback.contains("<title>API Monitor - OneUptime Docs</title>"));
    assert!(fallback.contains(r#"<h1 class="docs-title">API Monitor</h1>"#));
    assert!(fallback.contains("data-nav-group-title>Einführung</span>"));
    assert!(
        fallback.contains("href=\"/docs/de/introduction/getting-started\">\nErste Schritte</a>")
    );
    assert!(fallback.contains("href=\"/docs/de/monitor/website-monitor\">\nWebsite Monitor</a>"));
    assert!(fallback.contains("<p>Each monitor sends a request.</p>"));
    // Its neighbours in the nav, and a GitHub issue about it, in English.
    assert!(fallback.contains(
        r#"<a href="/docs/de/monitor/website-monitor" class="docs-pager__link" rel="prev">"#
    ));
    assert!(fallback.contains(r#"<a href="/docs/de/monitor/ping-monitor" class="docs-pager__link sm:items-end sm:text-end" rel="next">"#));
    assert!(fallback.contains(
        "title=Docs%3A%20API%20Monitor&amp;body=Page%3A%20%2Fdocs%2Fde%2Fmonitor%2Fapi-monitor%0A"
    ));

    // The German copy is its own canonical page, and its heading answers the
    // English anchor too.
    let translated = engine
        .render_html_page("de", "introduction/getting-started", None)
        .await
        .ok_or("getting started")?;
    assert!(translated.contains(r#"id="docs-content">"#));
    assert!(translated.contains(
        r#"<link rel="canonical" href="https://oneuptime.test/docs/de/introduction/getting-started">"#
    ));
    for (hreflang, lang) in [("en", "en"), ("de", "de"), ("x-default", "en")] {
        let alternate = format!(
            r#"<link rel="alternate" hreflang="{hreflang}" href="https://oneuptime.test/docs/{lang}/introduction/getting-started">"#
        );
        assert!(translated.contains(&alternate), "{alternate}");
    }
    assert!(translated.contains(r#"id="installieren" data-english-anchor="install""#));
    // Persian reads right to left around the English copy.
    let persian = engine
        .render_html_page("fa", "monitor/api-monitor", None)
        .await
        .ok_or("persian")?;
    assert!(persian.contains(r#"<html lang="fa" dir="rtl" class="h-full antialiased">"#));
    assert!(persian.contains(r#"id="docs-content" lang="en" dir="ltr">"#));
    // A nav page with no copy at all is none.
    assert!(engine
        .render_html_page("de", "monitor/ping-monitor", None)
        .await
        .is_none());

    // The sitemap lists each existing nav page in English and every language with a real
    // translation, skipping missing pages, English fallbacks, and links off the site.
    let app = router(engine);
    let sitemap = get(&app, "/docs/sitemap.xml").await?;
    assert_eq!(sitemap.status, StatusCode::OK);
    assert_eq!(
        sitemap.header("content-type"),
        Some("application/xml; charset=utf-8")
    );
    assert!(sitemap.body.contains(
        "<url><loc>https://oneuptime.test/docs/en/introduction/getting-started</loc></url>"
    ));
    assert!(sitemap.body.contains(
        "<url><loc>https://oneuptime.test/docs/de/introduction/getting-started</loc></url>"
    ));
    assert!(sitemap
        .body
        .contains("<url><loc>https://oneuptime.test/docs/en/monitor/api-monitor</loc></url>"));
    assert!(!sitemap.body.contains("/docs/fa/monitor/api-monitor"));
    assert!(!sitemap.body.contains("/docs/de/monitor/api-monitor"));
    assert!(!sitemap.body.contains("/monitor/ping-monitor"));
    assert!(!sitemap.body.contains("github.com"));

    // Second request hits the cache and returns identical XML.
    let cached_sitemap = get(&app, "/docs/sitemap.xml").await?;
    assert_eq!(cached_sitemap.status, StatusCode::OK);
    assert_eq!(cached_sitemap.body, sitemap.body);
    Ok(())
}

#[tokio::test]
async fn markdown_is_drawn_with_its_images_links_headings_and_callouts() -> TestResult {
    use ou_frontend_host::docs::{render_docs_markdown, DocsLocaleStrings};
    let german = DocsLocaleStrings {
        ui: HashMap::from([
            ("calloutTip".to_string(), "Tipp".to_string()),
            ("calloutInfo".to_string(), String::new()),
        ]),
        ..DocsLocaleStrings::default()
    };
    let markdown = concat!(
        "# Title\n\n",
        "# Again\n\n### Three\n\n#### Four\n\n###### Six\n\n",
        "Setext\nheading\n---\n\n",
        "## ![x](y.png) Pic\n\n",
        "![Shot](screen:monitor-page \"Monitor page\")\n\n",
        "![Gone](screen:no-such-shot)\n\n",
        "![Plain *em* alt](plain.png \"A title\") ![Bare](bare.png)\n\n",
        "See [the API monitor](/docs/monitor/api-monitor).\n\n",
        "> [!TIP] Inline tip\n\n",
        "> [!INFO]\n> Info body\n\n",
        "> [!IMPORTANT]\n\n> [!CAUTION]\n\n> [!DANGER]\n\n> [!DETAILS]\n\n",
        "> [!UNKNOWN]\n\n> [!broken\n",
    );
    let html = render_docs_markdown(
        markdown,
        "de",
        "de",
        &DocsPlaceholderContext::default(),
        &screens(),
        Some(&german),
        None,
    );
    for expected in [
        r#"<h1 id="again" class="docs-heading docs-h1"><span class="docs-heading__text">Again</span></h1>"#,
        r#"<h3 id="three" class="docs-heading docs-h3">"#,
        r##"<a class="docs-anchor" href="#four" aria-hidden="true" tabindex="-1">#</a></h4>"##,
        r#"<h6 id="six" class="docs-heading docs-h6"><span class="docs-heading__text">Six</span></h6>"#,
        r#"<h2 id="setext-heading" class="docs-heading docs-h2"><span class="docs-heading__text">Setext"#,
        r#"<h2 id="x-pic" class="docs-heading docs-h2"><span class="docs-heading__text">x Pic</span>"#,
        r#"<img src="/docs/static/images/screens/de/monitor-page.webp" alt="Shot" title="Monitor page" width="1200" height="810" class="docs-image docs-screen" loading="lazy" decoding="async" />"#,
        "<p>Gone</p>",
        r#"<img src="plain.png" alt="Plain em alt" title="A title" class="docs-image" loading="lazy" decoding="async" />"#,
        r#"<img src="bare.png" alt="Bare" class="docs-image" loading="lazy" decoding="async" />"#,
        r#"<a class="docs-link" href="/docs/de/monitor/api-monitor">the API monitor</a>"#,
        r#"<div class="docs-callout docs-callout--tip"><div class="docs-callout__head">"#,
        r#"<span class="docs-callout__label" data-docs-label="tip">Tipp</span></div><div class="docs-callout__body"><p>Inline tip</p>"#,
        r#"<span class="docs-callout__label" data-docs-label="info">Info</span></div><div class="docs-callout__body"><p>Info body</p>"#,
        r#"data-docs-label="important">Important</span>"#,
        r#"data-docs-label="caution">Caution</span>"#,
        r#"data-docs-label="danger">Danger</span>"#,
        r#"data-docs-label="details">Details</span>"#,
        r#"<blockquote class="docs-quote">"#,
    ] {
        assert!(html.contains(expected), "{expected}\n---\n{html}");
    }
    assert!(
        !html.contains("Title"),
        "the first line is the page's title"
    );
    assert!(html.contains("[!UNKNOWN]") && html.contains("[!broken"));

    // A page of one line has no body.
    assert_eq!(render("# Only a title", "en", "en"), "");
    Ok(())
}

#[tokio::test]
async fn a_language_tag_and_its_weight_are_read_as_reader_language_ts_reads_them() -> TestResult {
    use ou_frontend_host::docs::{match_docs_language_tag, negotiate_docs_language};
    // toSupportedLanguage: only zh-TW, zh-HK, zh-MO and zh-Hant are Traditional
    // Chinese; any other "zh-" or "zh_" tag is Simplified Chinese.
    assert_eq!(match_docs_language_tag("zh_TW"), Some("zh-CN"));
    assert_eq!(match_docs_language_tag("zh_HK"), Some("zh-CN"));
    assert_eq!(match_docs_language_tag("ZH-mo"), Some("zh-TW"));
    // A tag is lower-cased as JS lower-cases it: the Kelvin sign is a "k".
    assert_eq!(match_docs_language_tag("\u{212A}O"), Some("ko"));
    assert_eq!(match_docs_language_tag(" \u{FEFF}"), None);
    // getAcceptLanguageTags: a weight is read as Number() reads it, and only the
    // header's first 1024 characters are read.
    assert_eq!(negotiate_docs_language(Some("de;q=0x1, fr;q=0.5")), "de");
    assert_eq!(
        negotiate_docs_language(Some("de;Q=0.2, fr;q=-0, it;q=Infinity, es")),
        "es"
    );
    let long = format!("{}, de", "x".repeat(1100));
    assert_eq!(negotiate_docs_language(Some(&long)), "en");
    Ok(())
}

#[tokio::test]
async fn a_name_that_is_no_lang_json_is_a_two_name_docs_address() -> TestResult {
    // Index.ts routes only /docs/<route>/:lang.json to the JSON; any other name
    // there reaches /docs/:categorypath/:pagepath: an old page under "glossary"
    // goes to its English page, and search and search-index, never pages, are no
    // address. GET for a report's address is no page either (/docs/:lang).
    let app = router(engine_with(nav(), &monitor_pages()));
    let glossary = get(&app, "/docs/glossary/Terms?x=1").await?;
    assert_eq!(glossary.status, StatusCode::MOVED_PERMANENTLY);
    assert_eq!(
        glossary.header("location"),
        Some("/docs/en/glossary/terms?x=1")
    );
    for path in [
        "/docs/search/en",
        "/docs/search-index/en",
        "/docs/feedback",
        "/docs/search/found-nothing",
    ] {
        assert_eq!(
            get(&app, path).await?.status,
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_code_span_keeps_its_comment_whatever_its_first_character() -> TestResult {
    use ou_frontend_host::docs::slugify_markdown_heading;
    // MarkdownSlugify.ts CODE_SPAN: a comment in a code span is text on the page,
    // whatever character the span starts with; a comment outside one is not.
    assert_eq!(slugify_markdown_heading("`é<!-- x -->` y"), "é-x-y");
    assert_eq!(slugify_markdown_heading("`a``b` <!-- c --> d"), "ab-d");
    assert_eq!(slugify_markdown_heading("``a` <!-- c --> d"), "a-d");
    assert_eq!(
        slugify_markdown_heading("Keep \\<!-- x --> it"),
        "keep-x-it"
    );
    assert_eq!(slugify_markdown_heading("Open <!-- x"), "open-x");
    assert_eq!(slugify_markdown_heading("A & B; C &copy; D"), "a-b-c-d");
    assert_eq!(
        slugify_markdown_heading("![logo](x.png) [not a link] Title"),
        "logo-not-a-link-title"
    );
    Ok(())
}

#[tokio::test]
async fn an_english_anchor_is_no_new_id_where_the_page_has_it() -> TestResult {
    use ou_frontend_host::docs::{add_english_anchor_aliases, DocsAnchorAlias};
    // AnchorAliases.ts RENDERED_ID, /\sid="([^"]*)"/: an id after any white space
    // is the page's, and no alias takes it again.
    let aliases = [DocsAnchorAlias {
        anchor: "installieren".to_string(),
        english_anchor: "install".to_string(),
    }];
    let html = "<h2 id=\"installieren\" class=\"docs-heading docs-h2\">Installieren</h2><p\nid=\"install\">x</p>";
    assert_eq!(
        add_english_anchor_aliases(html, &aliases),
        "<h2 id=\"installieren\" data-english-anchor=\"install\" class=\"docs-heading docs-h2\">Installieren</h2><p\nid=\"install\">x</p>"
    );
    Ok(())
}

#[tokio::test]
async fn placeholders_are_filled_as_placeholders_ts_fills_them() -> TestResult {
    // Placeholders.ts: the permission placeholders are PermissionsTable.ts's
    // {{PERMISSION_*}}; the IP list is drawn one address a line; a value is put
    // in once, in Node's order; the Terraform and Crossplane versions read
    // RELEASE_VERSION_PATTERN, the image tags ProbeImage.getTag (VersionUtil).
    let context = DocsPlaceholderContext {
        role_permissions_table: "ROLES".to_string(),
        granular_permissions_table: "GRANULAR".to_string(),
        scope_exempt_roles_table: "EXEMPT".to_string(),
        role_permission_count: "5".to_string(),
        granular_permission_count: "120".to_string(),
        permission_group_count: "20".to_string(),
        ip_whitelist: " 10.0.0.1, ,10.0.0.2 ,".to_string(),
        ..DocsPlaceholderContext::default()
    };
    assert_eq!(
        context.render_placeholders(
            "{{PERMISSION_ROLE_TABLES}}|{{PERMISSION_GRANULAR_TABLES}}|{{PERMISSION_SCOPE_EXEMPT_ROLES}}|{{PERMISSION_ROLE_COUNT}}|{{PERMISSION_TOTAL_COUNT}}|{{PERMISSION_GROUP_COUNT}}"
        ),
        "ROLES|GRANULAR|EXEMPT|5|120|20"
    );
    assert_eq!(
        context.render_placeholders("{{IP_WHITELIST}}"),
        "- 10.0.0.1\n- 10.0.0.2"
    );
    for ip_whitelist in ["", " , "] {
        let none = DocsPlaceholderContext {
            ip_whitelist: ip_whitelist.to_string(),
            ..DocsPlaceholderContext::default()
        };
        assert_eq!(
            none.render_placeholders("{{IP_WHITELIST}}"),
            "- No IP addresses configured."
        );
    }
    let nested = DocsPlaceholderContext {
        ip_whitelist: "{{RELEASE_GIT_REF}}".to_string(),
        ..DocsPlaceholderContext::default()
    };
    assert_eq!(
        nested.render_placeholders("{{IP_WHITELIST}}"),
        "- {{RELEASE_GIT_REF}}"
    );

    let versions = |version: &str| {
        DocsPlaceholderContext {
            app_version: version.to_string(),
            ..DocsPlaceholderContext::default()
        }
        .render_placeholders(
            "{{TERRAFORM_PROVIDER_MATCHING}}|{{CROSSPLANE_PROVIDER_VERSION}}|{{PROBE_IMAGE_TAG}}|{{RUNNER_IMAGE_TAG}}|{{RESOURCE_AI_AGENT_IMAGE_TAG}}|{{KUBERNETES_AGENT_CHART_VERSION_FLAG}}|{{RELEASE_GIT_REF}}",
        )
    };
    assert_eq!(
        versions("01.02.03"),
        ">= 01.0, <= 01.02.03|v01.02.03|1.2.3|1.2.3|1.2.3| --version 1.2.3|1.2.3"
    );
    assert_eq!(
        versions(" v18.3.0+build-5.x "),
        ">= 1.0|v<version>|18.3.0|18.3.0|18.3.0| --version 18.3.0|18.3.0"
    );
    assert_eq!(
        versions("V18.3.0"),
        ">= 1.0|v<version>|18.3.0|18.3.0|18.3.0| --version 18.3.0|18.3.0"
    );
    for (version, constraint) in [
        ("18.3.0-rc.1", "~> 18.0"),
        ("18.3.0+", "~> 18.0"),
        ("1.2.3.4", "~> 1.0"),
        ("1.0.0", "~> 1.0"),
    ] {
        assert_eq!(
            versions(version),
            format!("{constraint}|v<version>|release|release|release||main"),
            "{version}"
        );
    }
    // RELEASE_VERSION_PATTERN takes any number of digits, VersionUtil ten at most.
    assert_eq!(
        versions("12345678901.0.0"),
        ">= 12345678901.0, <= 12345678901.0.0|v12345678901.0.0|release|release|release||main"
    );
    Ok(())
}

#[tokio::test]
async fn the_docs_files_are_kept_as_docs_static_assets_ts_says() -> TestResult {
    use sha2::{Digest, Sha256};
    // DocsStaticAssets.ts: a file of css/, fonts/, images/ or js/ asked for by its
    // current content (?v=, twelve hex digits of its SHA-256) is kept a year; a
    // picture at its plain address a day; anything else as serve-static keeps it,
    // max-age=0. The installers are sent as text. A dotfile is never served.
    let dir = tempfile::tempdir()?;
    for folder in ["css", "images", "scripts", ".hidden"] {
        std::fs::create_dir_all(dir.path().join(folder))?;
    }
    let css = b"body { color: #111; }";
    std::fs::write(dir.path().join("css/docs.css"), css)?;
    std::fs::write(dir.path().join("images/shot.png"), b"PNG")?;
    std::fs::write(dir.path().join("scripts/install.sh"), b"echo hi")?;
    std::fs::write(dir.path().join(".hidden/x.png"), b"x")?;
    let version = |bytes: &[u8]| hex::encode(Sha256::digest(bytes))[..12].to_string();
    let app = router(DocsEngine::new(
        "https://oneuptime.test",
        nav(),
        DocsContentStore {
            content_root: None,
            static_root: Some(dir.path().to_path_buf()),
            memory_pages: HashMap::new(),
        },
        DocsPlaceholderContext::default(),
        DocsScreenManifest::default(),
        HashMap::new(),
    ));
    let cache = |answer: &Answer| answer.header("cache-control").map(str::to_string);
    let year = Some("public, max-age=31536000, immutable".to_string());
    let day = Some("public, max-age=86400".to_string());
    let none = Some("public, max-age=0".to_string());

    let plain_css = get(&app, "/docs/static/css/docs.css").await?;
    assert_eq!(plain_css.status, StatusCode::OK);
    assert_eq!(plain_css.body, "body { color: #111; }");
    assert_eq!(cache(&plain_css), none);
    let current = format!("/docs/static/css/docs.css?v={}", version(css));
    assert_eq!(cache(&get(&app, &current).await?), year);
    let stale = get(&app, "/docs/static/css/docs.css?v=0123456789ab").await?;
    assert_eq!(cache(&stale), none);
    let twice = format!("{current}&v={}", version(css));
    assert_eq!(cache(&get(&app, &twice).await?), none);
    let doubled = get(&app, "/docs/static//css/docs.css").await?;
    assert_eq!(doubled.status, StatusCode::OK);
    // A browser that takes gzip gets the build's compressed copy, kept the same way.
    std::fs::write(dir.path().join("css/docs.css.gz"), b"gz")?;
    let compressed = get_with(
        &app,
        "/docs/static/css/docs.css",
        header::ACCEPT_ENCODING,
        "gzip",
    )
    .await?;
    assert_eq!(compressed.header("content-encoding"), Some("gzip"));
    assert_eq!(compressed.body, "gz");
    assert_eq!(cache(&compressed), none);

    let png = get(&app, "/docs/static/images/shot.png").await?;
    assert_eq!(png.status, StatusCode::OK);
    assert_eq!(png.header("content-type"), Some("image/png"));
    assert_eq!(cache(&png), day);
    let png_current = format!("/docs/static/images/shot.png?v={}", version(b"PNG"));
    assert_eq!(cache(&get(&app, &png_current).await?), year);

    let script = get(&app, "/docs/static/scripts/install.sh").await?;
    assert_eq!(script.status, StatusCode::OK);
    assert_eq!(
        script.header("content-type"),
        Some("text/plain; charset=utf-8")
    );
    assert_eq!(cache(&script), none);

    for path in [
        "/docs/static/.hidden/x.png",
        "/docs/static/images/missing.png",
        "/docs/static//etc/hostname",
    ] {
        assert_eq!(
            get(&app, path).await?.status,
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    // An engine without a static folder serves none.
    let bare = router(engine_with(nav(), &[]));
    assert_eq!(
        get(&bare, "/docs/static/css/docs.css").await?.status,
        StatusCode::NOT_FOUND
    );
    Ok(())
}

#[tokio::test]
async fn a_markdown_page_that_is_not_there_is_an_empty_html_404() -> TestResult {
    // Index.ts: res.status(404); res.send("") - Express sends a string as text/html
    // - with the X-Robots-Tag every /docs/as-markdown answer carries.
    let app = router(engine_with(nav(), &monitor_pages()));
    for path in [
        "/docs/as-markdown/en/monitor/nothing",
        "/docs/as-markdown/monitor/nothing",
    ] {
        let answer = get(&app, path).await?;
        assert_eq!(answer.status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(
            answer.header("content-type"),
            Some("text/html; charset=utf-8"),
            "{path}"
        );
        assert_eq!(answer.header("x-robots-tag"), Some("noindex"), "{path}");
        assert_eq!(answer.body, "", "{path}");
    }
    Ok(())
}

#[tokio::test]
async fn a_search_report_is_measured_as_javascript_measures_text() -> TestResult {
    // DocsSearchReport.read: query.slice(0, 500).trim(), at least 2 long, in UTF-16
    // units: "😀" is 2 long, and 300 of them are cut to 250.
    let sink = Arc::new(RecordingAnalyticsSink::default());
    let engine = Arc::new(
        engine_with(nav(), &monitor_pages())
            .with_edition(DocsEdition::Cloud)
            .with_analytics_sink(Arc::clone(&sink) as Arc<dyn DocsAnalyticsSink>),
    );
    let app = Arc::clone(&engine).into_router();
    let emoji = post_json(&app, "/docs/search/found-nothing", r#"{"query":"😀"}"#).await?;
    assert_eq!(emoji.status, StatusCode::NO_CONTENT);
    let many = format!(r#"{{"query":"{}"}}"#, "😀".repeat(300));
    let cut = post_json(&app, "/docs/search/found-nothing", &many).await?;
    assert_eq!(cut.status, StatusCode::NO_CONTENT);
    let lengths: Vec<u64> = sink
        .events
        .lock()
        .iter()
        .filter_map(|event| event.properties.get("query_length")?.as_u64())
        .collect();
    assert_eq!(lengths, vec![2, 500]);
    Ok(())
}

#[tokio::test]
async fn an_old_docs_address_redirects_as_its_index_ts_route_does() -> TestResult {
    use ou_frontend_host::docs::resolve_docs_permanent_redirect;
    // Index.ts's routes for moved pages redirect to the new address alone: none of
    // them carries the query (only a category's and an old page's do, withQueryOf).
    let app = router(engine_with(nav(), &monitor_pages()));
    for (from, to, noindex) in [
        ("/docs/copilot?utm=x", "/docs/en/ai/ai-agent", None),
        (
            "/docs/zh/monitor/api-monitor?x=1",
            "/docs/zh-CN/monitor/api-monitor",
            None,
        ),
        (
            "/docs/as-markdown/de/copilot?x=1",
            "/docs/as-markdown/de/ai/ai-agent",
            Some("noindex"),
        ),
    ] {
        let answer = get(&app, from).await?;
        assert_eq!(answer.status, StatusCode::MOVED_PERMANENTLY, "{from}");
        assert_eq!(answer.header("location"), Some(to), "{from}");
        assert_eq!(answer.header("x-robots-tag"), noindex, "{from}");
    }
    for (from, to) in [
        (
            "/docs/as-markdown/de/copilot/x",
            "/docs/as-markdown/de/ai/ai-agent",
        ),
        ("/docs/as-markdown/copilot", "/docs/as-markdown/ai/ai-agent"),
        (
            "/docs/as-markdown/self-hosted/integration-network-access",
            "/docs/as-markdown/en/integrations/index",
        ),
        (
            "/docs/as-markdown/runbooks/credentials",
            "/docs/as-markdown/ai/infrastructure-ai-agents",
        ),
        (
            "/docs/as-markdown/monitor/monitor",
            "/docs/as-markdown/monitor/create-monitor",
        ),
        ("/docs/fr/copilot", "/docs/fr/ai/ai-agent"),
        ("/docs/copilot/a", "/docs/en/ai/ai-agent"),
    ] {
        assert_eq!(
            resolve_docs_permanent_redirect(from).as_deref(),
            Some(to),
            "{from}"
        );
    }
    assert_eq!(resolve_docs_permanent_redirect("/docs/xx/copilot"), None);
    Ok(())
}

const KUBERNETES_AGENT: &str = "# Kubernetes Agent\n\nInstall the kubernetes agent with helm.\n\n## Install The Agent With Helm\n\nRun helm install agent to install the agent in your cluster.\n\n```bash\nhelm install agent\n```\n\n### Upgrade\n\nRun helm upgrade to move to a new version.\n\n## Uninstall\n\nRun helm uninstall when you are done.\n";

fn logging_page() -> String {
    format!(
        "# Logging\n\nSend logging data to OneUptime.\n\n## Logging Agents\n\n{}Fluentbit ships each line. {}\n",
        "Each agent reads its files. ".repeat(10),
        "Each agent reads its files. ".repeat(5)
    )
}

/// An engine over a "Guides" group of English pages (title, address, whether a guide, Markdown).
fn guides(pages: &[(&str, &str, bool, &str)]) -> Arc<DocsEngine> {
    let links = pages
        .iter()
        .map(|(title, url, is_guide, _)| link(title, url, *is_guide))
        .collect();
    let named = |names: Vec<&str>| -> HashMap<String, String> {
        names
            .iter()
            .map(|name| (name.to_string(), name.to_string()))
            .collect()
    };
    let english = DocsLocaleStrings {
        nav_groups: named(vec!["Guides"]),
        nav_links: named(pages.iter().map(|(title, ..)| *title).collect()),
        ..DocsLocaleStrings::default()
    };
    let memory_pages = pages
        .iter()
        .filter_map(|(_, url, _, markdown)| {
            let page = url.strip_prefix("/docs/")?;
            Some((
                ("en".to_string(), page.to_string()),
                (*markdown).to_string(),
            ))
        })
        .collect();
    Arc::new(DocsEngine::new(
        "https://oneuptime.test/",
        vec![group("Monitoring", "Guides", links)],
        DocsContentStore {
            content_root: None,
            static_root: None,
            memory_pages,
        },
        DocsPlaceholderContext::default(),
        DocsScreenManifest::default(),
        HashMap::from([("en".to_string(), english)]),
    ))
}

#[tokio::test]
async fn the_docs_search_ranks_titles_sections_and_other_words() -> TestResult {
    let logging = logging_page();
    let engine = guides(&[
        (
            "Kubernetes Agent",
            "/docs/guides/kubernetes-agent",
            true,
            KUBERNETES_AGENT,
        ),
        ("Logging", "/docs/guides/logging", false, &logging),
        (
            "GitHub",
            "https://github.com/OneUptime/oneuptime",
            false,
            "",
        ),
    ]);

    // A word the docs do not have, near or by its start, finds nothing.
    let nothing = engine.search("zzzz", "en", None).await?;
    assert_eq!(nothing.query, "zzzz");
    assert!(nothing.results.is_empty() && nothing.words.is_empty());
    let off_the_docs = engine.search("github", "en", None).await?;
    assert!(
        off_the_docs.results.is_empty(),
        "a link off the site is no page"
    );

    // The start of a word finds it; the page whose title it is comes first.
    let kube = engine.search("kube", "en", None).await?;
    assert_eq!(kube.words, vec!["kubernetes"]);
    assert_eq!(kube.results[0].title, "Kubernetes Agent");
    assert!(!kube.results[0].is_section && kube.results[0].is_guide);

    // A word is found however it ends, and the page named so comes before its sections.
    for query in ["logs", "logging"] {
        let found = engine.search(query, "en", None).await?;
        assert_eq!(found.words, vec!["logging"], "{query}");
        assert_eq!(found.results[0].url, "/docs/en/guides/logging", "{query}");
        assert!(!found.results[0].is_section, "{query}");
    }

    // Three words or more, together as written, lift the section that has them.
    let phrase = engine.search("helm install agent", "en", None).await?;
    assert_eq!(phrase.results[0].title, "Install The Agent With Helm");
    assert_eq!(
        phrase.results[0].url,
        "/docs/en/guides/kubernetes-agent#install-the-agent-with-helm"
    );
    assert_eq!(phrase.results[0].r#where, "Guides › Kubernetes Agent");

    // At most three results of one page; a word with nothing to find is passed over.
    for query in ["helm", "helm zzzz"] {
        let found = engine.search(query, "en", None).await?;
        assert_eq!(found.results.len(), 3, "{query}");
    }

    // Where no result has every word, those with half of them are shown.
    let partial = engine.search("upgrade logging", "en", None).await?;
    for place in ["#upgrade", "/guides/logging"] {
        assert!(
            partial.results.iter().any(|r| r.url.ends_with(place)),
            "{place}"
        );
    }

    // Words every question has are nothing to find.
    let question = engine.search("how to", "en", None).await?;
    assert!(question.results.is_empty(), "{:?}", question.results);

    // Another word for a word: k8s.
    let other = engine.search("k8s", "en", None).await?;
    assert_eq!(other.words, vec!["kubernetes"]);

    // A long section is shown around its first match, cut on both sides.
    let found = engine.search("fluentbit", "en", None).await?;
    let snippet = &found.results[0].snippet;
    assert!(
        snippet.starts_with('…') && snippet.ends_with('…'),
        "{snippet}"
    );
    assert!(snippet.contains("Fluentbit ships each line."), "{snippet}");
    Ok(())
}

#[tokio::test]
async fn english_anchors_go_only_on_the_docs_own_headings() -> TestResult {
    use ou_frontend_host::docs::{
        add_english_anchor_aliases, read_markdown_headings, DocsAnchorAlias,
    };
    // AnchorAliases.ts RENDERED_HEADING: only `<hN id="..." class="docs-heading
    // docs-hN">` takes an English anchor, the next pair with its anchor; a pair
    // whose English anchor is its own, or none, adds no element.
    let alias = |anchor: &str, english: &str| DocsAnchorAlias {
        anchor: anchor.to_string(),
        english_anchor: english.to_string(),
    };
    let aliases = [
        alias("erste", "first"),
        alias("gleich", "gleich"),
        alias("leer", ""),
    ];
    let html = concat!(
        "<hr><header>x</header>",
        "<h2 class=\"x\">No id first</h2>",
        "<h2 id=\"erste\" class=\"other\">Tail</h2>",
        "<h2 id=\"unknown\" class=\"docs-heading docs-h2\">U</h2>",
        "<h2 id=\"erste\" class=\"docs-heading docs-h2\">E</h2>",
        "<h3 id=\"gleich\" class=\"docs-heading docs-h3\">G</h3>",
        "<h2 id=\"leer\" class=\"docs-heading docs-h2\">L</h2>",
        "<p data-id=\"first\">",
    );
    assert_eq!(
        add_english_anchor_aliases(html, &aliases),
        concat!(
            "<hr><header>x</header>",
            "<h2 class=\"x\">No id first</h2>",
            "<h2 id=\"erste\" class=\"other\">Tail</h2>",
            "<h2 id=\"unknown\" class=\"docs-heading docs-h2\">U</h2>",
            "<h2 id=\"erste\" data-english-anchor=\"first\" class=\"docs-heading docs-h2\"><span id=\"first\" class=\"docs-heading__alias\" aria-hidden=\"true\"></span>E</h2>",
            "<h3 id=\"gleich\" data-english-anchor=\"gleich\" class=\"docs-heading docs-h3\">G</h3>",
            "<h2 id=\"leer\" class=\"docs-heading docs-h2\">L</h2>",
            "<p data-id=\"first\">",
        )
    );
    assert_eq!(
        add_english_anchor_aliases("<h2 id=\"open", &aliases),
        "<h2 id=\"open"
    );
    assert_eq!(add_english_anchor_aliases("<p>x</p>", &[]), "<p>x</p>");

    // A fence before the first heading is no heading's code.
    let headings = read_markdown_headings("```js\nx\n```\n# A");
    assert_eq!(headings.len(), 1);
    assert_eq!(headings[0].text, "A");
    assert!(headings[0].code.is_empty());
    Ok(())
}

#[tokio::test]
async fn the_404_page_draws_the_nav_and_the_search_box_at_the_address_asked_for() -> TestResult {
    let engine = DocsEngine::new(
        "https://oneuptime.test",
        nav(),
        DocsContentStore::default(),
        DocsPlaceholderContext::default(),
        DocsScreenManifest::default(),
        HashMap::from([("en".to_string(), english())]),
    );
    let app = router(engine);
    let missing = get(&app, "/docs/compliance?from=nav").await?;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    assert!(missing.body.contains("Page not found"));
    assert!(missing.body.contains("data-search-open"));
    assert!(missing.body.contains(
        r#"href="/docs/en/introduction/getting-started" class="docs-btn docs-btn--primary""#
    ));
    assert!(missing
        .body
        .contains("data-nav-group-title>Introduction</span>"));
    // The language switcher keeps the address asked for.
    assert!(missing.body.contains("/docs/compliance?from=nav"));
    // No stylesheet is built here, so the page builds its styles in the browser.
    assert!(missing
        .body
        .contains("/oneuptime-assets/tailwind/tailwind-3.4.5.js"));
    Ok(())
}

#[tokio::test]
async fn the_built_stylesheet_is_linked_and_served_as_node_serves_it() -> TestResult {
    use ou_frontend_host::docs::views::{is_tailwind_stylesheet_name, DocsTailwindStylesheet};
    assert!(is_tailwind_stylesheet_name("tailwind.0123456789ab.css"));
    for name in [
        "tailwind.0123456789AB.css",
        "tailwind.0123456789a.css",
        "tailwind.0123456789abc.css",
        "tailwind.0123456789ab.js",
        "style.0123456789ab.css",
        "tailwind.01234567890g.css",
    ] {
        assert!(!is_tailwind_stylesheet_name(name), "{name}");
    }

    // A folder that is not there, or that holds two builds, has none.
    let dir = tempfile::tempdir()?;
    assert_eq!(DocsTailwindStylesheet::find(&dir.path().join("none")), None);
    std::fs::write(dir.path().join("tailwind.aaaaaaaaaaaa.css"), "a{}")?;
    std::fs::write(dir.path().join("tailwind.bbbbbbbbbbbb.css"), "b{}")?;
    assert_eq!(DocsTailwindStylesheet::find(dir.path()), None);
    std::fs::remove_file(dir.path().join("tailwind.bbbbbbbbbbbb.css"))?;
    std::fs::write(dir.path().join("notes.txt"), "not a build")?;
    let sheet = DocsTailwindStylesheet::find(dir.path()).ok_or("one build")?;
    assert_eq!(sheet.href(), "/docs/tailwind/tailwind.aaaaaaaaaaaa.css");

    let engine = engine_with(nav(), &monitor_pages()).with_tailwind_directory(dir.path());
    let app = router(engine);
    // The pages link it, and no longer build their styles in the browser.
    let page = get(&app, "/docs/en/monitor/website-monitor").await?;
    assert_eq!(page.status, StatusCode::OK);
    assert!(page
        .body
        .contains("/docs/tailwind/tailwind.aaaaaaaaaaaa.css"));
    // This build's address is kept for a year; another build's gets this one's, kept nowhere.
    let current = get(&app, "/docs/tailwind/tailwind.aaaaaaaaaaaa.css").await?;
    assert_eq!(current.status, StatusCode::OK);
    assert_eq!(current.body, "a{}");
    assert_eq!(
        current.header("cache-control"),
        Some("public, max-age=31536000, immutable")
    );
    // Asked for compressed, with no compressed copy built: the file as it is.
    let gzip = get_with(
        &app,
        "/docs/tailwind/tailwind.aaaaaaaaaaaa.css",
        header::ACCEPT_ENCODING,
        "gzip, br",
    )
    .await?;
    assert_eq!(gzip.status, StatusCode::OK);
    assert_eq!(gzip.body, "a{}");
    let other = get(&app, "/docs/tailwind/tailwind.cccccccccccc.css").await?;
    assert_eq!(other.status, StatusCode::OK);
    assert_eq!(other.body, "a{}");
    assert_eq!(other.header("cache-control"), Some("no-store"));
    // Any other name there is the docs' to answer (an old address with no language), and a
    // build that went away is not found.
    let stranger = get(&app, "/docs/tailwind/site.css").await?;
    assert_eq!(stranger.status, StatusCode::MOVED_PERMANENTLY);
    assert_eq!(
        stranger.header("location"),
        Some("/docs/en/tailwind/site.css")
    );
    std::fs::remove_file(dir.path().join("tailwind.aaaaaaaaaaaa.css"))?;
    let gone = get(&app, "/docs/tailwind/tailwind.aaaaaaaaaaaa.css").await?;
    assert_eq!(gone.status, StatusCode::NOT_FOUND);

    // Without a build, the address is the docs' like any other.
    let plain = router(engine_with(nav(), &monitor_pages()));
    let unbuilt = get(&plain, "/docs/tailwind/tailwind.aaaaaaaaaaaa.css").await?;
    assert_eq!(unbuilt.status, StatusCode::MOVED_PERMANENTLY);
    Ok(())
}

#[test]
fn each_language_s_strings_are_read_from_its_file() -> TestResult {
    use ou_frontend_host::docs::load_docs_locales;
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("en.json"),
        r#"{"ui":{"menu":"Menu"},"navSections":{},"navGroups":{},"navLinks":{"Glossary":"Glossary"}}"#,
    )?;
    std::fs::write(dir.path().join("de.json"), "not json")?;
    let locales = load_docs_locales(dir.path());
    assert_eq!(locales.len(), 1);
    let en = locales.get("en").ok_or("en")?;
    assert_eq!(en.ui.get("menu").map(String::as_str), Some("Menu"));

    // Every language the image ships reads.
    let shipped = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../packages/App/FeatureSet/Docs/Locales");
    let locales = load_docs_locales(&shipped);
    assert_eq!(locales.len(), 17);
    let en = locales.get("en").ok_or("shipped en")?;
    assert_eq!(
        en.nav_links.get("API Monitor").map(String::as_str),
        Some("API Monitor")
    );
    Ok(())
}

#[test]
fn words_are_read_as_make_t_reads_them() {
    use ou_frontend_host::docs::views::{localize_docs_url, translate};
    use ou_frontend_host::docs::DocsLocaleStrings;
    let words = |pairs: &[(&str, &str)]| -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    };
    let locales = HashMap::from([
        (
            "en".to_string(),
            DocsLocaleStrings {
                ui: words(&[("menu", "Menu"), ("search", "Search")]),
                nav_sections: words(&[("Monitoring", "Monitoring")]),
                nav_groups: words(&[("Monitor", "Monitor")]),
                nav_links: words(&[("Glossary", "Glossary")]),
            },
        ),
        (
            "de".to_string(),
            DocsLocaleStrings {
                ui: words(&[("menu", "Menü"), ("search", "")]),
                nav_sections: words(&[("Monitoring", "Überwachung")]),
                nav_groups: words(&[("Monitor", "Monitore")]),
                nav_links: words(&[("Glossary", "Glossar")]),
            },
        ),
    ]);
    assert_eq!(translate(&locales, "de", "ui.menu"), "Menü");
    assert_eq!(
        translate(&locales, "de", "navSections.Monitoring"),
        "Überwachung"
    );
    assert_eq!(translate(&locales, "de", "navGroups.Monitor"), "Monitore");
    assert_eq!(translate(&locales, "de", "navLinks.Glossary"), "Glossar");
    // Left empty, English's; in no language, the key; an unknown language reads English.
    assert_eq!(translate(&locales, "de", "ui.search"), "Search");
    assert_eq!(translate(&locales, "de", "ui.nothing"), "ui.nothing");
    assert_eq!(translate(&locales, "xx", "ui.menu"), "Menu");
    assert_eq!(translate(&locales, "fr", "ui.menu"), "Menu");
    // A key of no section is itself.
    assert_eq!(translate(&locales, "de", "menu"), "menu");
    assert_eq!(translate(&locales, "de", "other.menu"), "other.menu");

    assert_eq!(
        localize_docs_url("/docs/monitor/api-monitor", "de"),
        "/docs/de/monitor/api-monitor"
    );
    assert_eq!(
        localize_docs_url("/docs/fr/monitor/api-monitor", "de"),
        "/docs/de/monitor/api-monitor"
    );
    assert_eq!(localize_docs_url("/docs/fr", "de"), "/docs/de/");
    assert_eq!(
        localize_docs_url("/docs/monitor/api-monitor", "xx"),
        "/docs/en/monitor/api-monitor"
    );
    assert_eq!(
        localize_docs_url("https://github.com/OneUptime/oneuptime", "de"),
        "https://github.com/OneUptime/oneuptime"
    );
}

#[test]
fn the_nav_is_listed_in_runs_of_one_section_with_each_group_s_icon() {
    use ou_frontend_host::docs::views::{docs_nav_icon, nav_runs, DOCS_DEFAULT_ICON};
    let locales = HashMap::from([("en".to_string(), english())]);
    let mut groups = nav();
    let probes = vec![link("Custom Probes", "/docs/probe/custom-probe", false)];
    groups.insert(2, group("Monitoring", "Probes", probes));
    let runs = nav_runs(&groups, &locales, "fr");
    let shape: Vec<(String, Vec<(usize, String)>)> = runs
        .iter()
        .map(|run| {
            let groups = run
                .groups
                .iter()
                .map(|g| (g.index, g.title.clone()))
                .collect();
            (run.title.clone(), groups)
        })
        .collect();
    assert_eq!(
        shape,
        vec![
            (
                "Get Started".to_string(),
                vec![(0, "Introduction".to_string())]
            ),
            (
                "Monitoring".to_string(),
                vec![(1, "Monitor".to_string()), (2, "Probes".to_string())]
            ),
            (
                "Get Started".to_string(),
                vec![(3, "Community".to_string())]
            ),
        ]
    );
    let first = runs.first().and_then(|run| run.groups.first());
    assert_eq!(
        first.and_then(|g| g.links.first()).map(|l| l.url.as_str()),
        Some("/docs/fr/introduction/getting-started")
    );
    assert_eq!(first.map(|g| g.icon), Some(docs_nav_icon("Introduction")));
    assert_ne!(docs_nav_icon("Introduction"), DOCS_DEFAULT_ICON);
    assert_eq!(docs_nav_icon("Community"), DOCS_DEFAULT_ICON);
}

#[test]
fn values_are_written_as_ejs_writes_them() -> TestResult {
    use minijinja::{context, AutoEscape, Environment};
    use ou_frontend_host::docs::views::{without_indentation, write_as_ejs};
    let mut env = Environment::new();
    env.set_formatter(write_as_ejs);
    env.set_auto_escape_callback(|name| {
        if name.ends_with(".html") {
            AutoEscape::Html
        } else {
            AutoEscape::None
        }
    });
    env.add_template(
        "page.html",
        "[{{ none }}|{{ missing }}|{{ text }}|{{ text|safe }}]",
    )?;
    env.add_template("page.txt", "[{{ text }}]")?;
    let values = context! { none => (), text => r#"<a href="x">Tom & 'Jerry'/</a>"# };
    assert_eq!(
        env.get_template("page.html")?.render(&values)?,
        r#"[||&lt;a href=&#34;x&#34;&gt;Tom &amp; &#39;Jerry&#39;/&lt;/a&gt;|<a href="x">Tom & 'Jerry'/</a>]"#
    );
    assert_eq!(
        env.get_template("page.txt")?.render(&values)?,
        r#"[<a href="x">Tom & 'Jerry'/</a>]"#
    );
    assert_eq!(without_indentation("  <a>\n\n    b  \n\t\n"), "<a>\nb");
    Ok(())
}

#[test]
fn the_views_draw_what_they_are_given_and_nothing_they_do_not_have() {
    use ou_frontend_host::docs::views::{DocsPageView, DocsStaticUrls, DocsViews};
    let views = DocsViews::new(
        Arc::new(HashMap::new()),
        Arc::new(DocsStaticUrls::default()),
    );
    assert_eq!(format!("{views:?}"), "DocsViews { .. }");
    assert_eq!(views.render("missing.html", &DocsPageView::default()), None);
    let page = DocsPageView {
        lang: "en".to_string(),
        dir: "ltr",
        ..DocsPageView::default()
    };
    let drawn = views.render("not_found.html", &page).unwrap_or_default();
    assert!(drawn.starts_with("<!DOCTYPE html>"), "{drawn}");
    assert!(drawn.contains("/docs/static/css/"));
}

#[test]
fn the_docs_files_are_addressed_by_their_content() -> TestResult {
    use ou_frontend_host::docs::views::DocsStaticUrls;
    let root = tempfile::tempdir()?;
    std::fs::create_dir_all(root.path().join("css"))?;
    std::fs::write(root.path().join("css/docs.css"), "body{}")?;
    std::fs::write(root.path().join("favicon.ico"), "icon")?;
    let urls = DocsStaticUrls::new(Some(root.path().to_path_buf()));
    // sha256("body{}"), its first 12 hex digits.
    let first = urls.url("/css/docs.css");
    assert_eq!(first, "/docs/static/css/docs.css?v=7c98040a5416");
    assert_eq!(urls.url("css/docs.css"), first);
    // A changed file is read again.
    std::fs::write(root.path().join("css/docs.css"), "body{margin:0}")?;
    assert_ne!(urls.url("/css/docs.css"), first);
    // Outside the folders named by content, missing, a folder, or a step up: as it is.
    assert_eq!(urls.url("/favicon.ico"), "/docs/static/favicon.ico");
    assert_eq!(urls.url("/css/none.css"), "/docs/static/css/none.css");
    assert_eq!(urls.url("/css"), "/docs/static/css");
    assert_eq!(
        urls.url("/css/../favicon.ico"),
        "/docs/static/css/../favicon.ico"
    );
    assert_eq!(
        DocsStaticUrls::new(None).url("/css/docs.css"),
        "/docs/static/css/docs.css"
    );
    Ok(())
}

#[test]
fn a_copy_left_in_english_is_no_translation() {
    use ou_frontend_host::docs::translations::{
        sentences, written_part, EnglishPage, REFERENCE_MARKER, UNTRANSLATED_PAGE_MARKER,
    };
    let english = "# Monitors\n\nEach monitor sends a request to your service.\nIt checks the answer against your criteria.\n";
    let page = EnglishPage::read(english);
    // The page itself, or a copy that says it is still to be translated.
    assert!(page.is_copied_by(english));
    assert!(page.is_copied_by(&format!(
        "<!-- {UNTRANSLATED_PAGE_MARKER} -->\n# Monitore\n"
    )));
    // Most of its sentences English's: a copy. Half or fewer: a translation.
    assert!(page.is_copied_by(
        "# Monitore\n\nEach monitor sends a request to your service.\nIt checks the answer against your criteria.\nJeder Monitor sendet eine Anfrage.\n"
    ));
    assert!(!page.is_copied_by(
        "# Monitore\n\nEach monitor sends a request to your service.\nJeder Monitor sendet eine Anfrage an Ihren Dienst.\n"
    ));
    // With no sentence to compare, only the page itself, give or take the white space
    // JavaScript's trim() takes.
    let glossary = EnglishPage::read("# Glossary\n");
    assert!(glossary.is_copied_by("\u{feff}# Glossary\n\u{a0}"));
    assert!(!glossary.is_copied_by("# Glossar\n"));
    assert!(!page.is_copied_by("# Monitore\n"));

    // What reads as a sentence: prose of 20 letters, in any script, outside code.
    let read = sentences(concat!(
        "Short line.\n",
        "| a table row that is long enough to be one |\n",
        "::: tip a component that is long enough to be one\n",
        "@tab a tab that is long enough to be one sentence\n",
        "<!-- a comment that is long enough to be one -->\n",
        "> > A quoted line is read without its markers.\n",
        "```bash\n",
        "echo this command is long enough to be a sentence\n",
        "``\n",
        "~~~\n",
        "````\n",
        "Once the code closes, this line is a sentence.\n",
        "~~~~ a fence that is long enough to be read as one\n",
        "~~~ inside it\n",
        "~~~~~\n",
        "`npm install` [the docs](https://oneuptime.com/docs) {{ placeholder }}\n",
        "See https://oneuptime.com/docs/introduction/getting-started now\n",
        "Überwachung für alle Dienste hier\n",
        "监控您的所有服务并在出现问题时立即通知您的团队成员以便快速处理\n",
        "𝐀𝐁𝐂𝐃𝐄𝐅𝐆𝐇𝐈𝐉𝐊𝐋𝐌𝐍𝐎𝐏𝐐𝐑𝐒𝐓\n",
        "```\rnot a fence, as JavaScript reads it\n",
    ));
    assert_eq!(
        read,
        vec![
            "A quoted line is read without its markers.",
            "Once the code closes, this line is a sentence.",
            "Überwachung für alle Dienste hier",
            "监控您的所有服务并在出现问题时立即通知您的团队成员以便快速处理",
            "```\rnot a fence, as JavaScript reads it",
        ]
    );

    // The settings reference's generated list is no one's writing.
    let generated = format!("Written by hand, long enough.\n{REFERENCE_MARKER}\nGenerated.\n");
    assert_eq!(written_part(&generated), "Written by hand, long enough.\n");
    assert_eq!(written_part("No marker."), "No marker.");
}

#[tokio::test]
async fn a_page_s_translations_are_only_the_languages_it_is_written_in() -> TestResult {
    let english_page = "# API Monitor\n\nEach monitor sends a request to your service.\nIt checks the answer against your criteria.\n";
    let engine = engine_with(
        nav(),
        &[
            ("en", "monitor/api-monitor", english_page),
            (
                "fr",
                "monitor/api-monitor",
                "# API Monitor\n\nChaque moniteur envoie une requête à votre service.\n",
            ),
            ("de", "monitor/api-monitor", english_page),
            (
                "es",
                "monitor/api-monitor",
                "# API Monitor\n\n<!-- TODO(i18n) -->\nEach monitor sends a request.\n",
            ),
            // A copy with no English page names nothing.
            (
                "fr",
                "monitor/ping-monitor",
                "# Ping\n\nUn moniteur ping vérifie que l'hôte répond.\n",
            ),
        ],
    );
    let french = engine
        .render_html_page("fr", "monitor/api-monitor", None)
        .await
        .ok_or("french")?;
    assert!(french.contains(r#"hreflang="en""#));
    assert!(french.contains(r#"hreflang="fr""#));
    assert!(french.contains(r#"hreflang="x-default""#));
    assert!(!french.contains(r#"hreflang="de""#));
    assert!(!french.contains(r#"hreflang="es""#));
    // The German copy is English's: its canonical page is English, and it names none.
    let german = engine
        .render_html_page("de", "monitor/api-monitor", None)
        .await
        .ok_or("german")?;
    assert!(german.contains(
        r#"<link rel="canonical" href="https://oneuptime.test/docs/en/monitor/api-monitor">"#
    ));
    assert!(!german.contains("hreflang"));
    let ping = engine
        .render_html_page("fr", "monitor/ping-monitor", None)
        .await
        .ok_or("ping")?;
    assert!(ping.contains(
        r#"<link rel="canonical" href="https://oneuptime.test/docs/en/monitor/ping-monitor">"#
    ));
    assert!(!ping.contains("hreflang"));
    Ok(())
}

/// Removes `<pre>...</pre>` and `<code...>...</code>` spans from rendered HTML so we can check
/// that no raw container markers leaked into prose outside code samples.
fn strip_code_and_pre_html(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while !rest.is_empty() {
        let next_pre = rest.find("<pre");
        let next_code = rest.find("<code");
        let next = match (next_pre, next_code) {
            (Some(a), Some(b)) => Some(if a <= b {
                (a, "</pre>")
            } else {
                (b, "</code>")
            }),
            (Some(a), None) => Some((a, "</pre>")),
            (None, Some(b)) => Some((b, "</code>")),
            (None, None) => None,
        };
        let Some((pos, close_tag)) = next else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..pos]);
        let after_start = &rest[pos..];
        if let Some(end_pos) = after_start.find(close_tag) {
            rest = &after_start[end_pos + close_tag.len()..];
        } else {
            break;
        }
    }
    out
}

#[tokio::test]
async fn every_real_english_docs_page_renders_extensions_screens_placeholders_and_glossary(
) -> TestResult {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .ok_or("repo root")?;
    let docs_root = repo_root.join("packages/App/FeatureSet/Docs");
    let content_root = docs_root.join("Content");
    let static_root = docs_root.join("Static");
    let en_root = content_root.join("en");
    if !en_root.is_dir() {
        return Ok(());
    }

    let screens = DocsScreenManifest::load_from_static_root(&static_root);
    assert!(
        screens.resolve("ingestion-keys", "en").is_some(),
        "manifest.json should load real shots"
    );
    let locales = load_docs_locales(&docs_root.join("Locales"));
    let placeholders = DocsPlaceholderContext::from_runtime();

    // Runtime placeholders must be real (never sample test rows or hardcoded old 18.7.0 when VERSION is newer).
    assert!(!placeholders
        .role_permissions_table
        .contains("| Owner | All |"));
    assert!(placeholders.cli_resource_commands.lines().count() > 50);
    assert!(placeholders
        .azure_stream_kept_metrics
        .contains("Microsoft.Compute/virtualMachines"));
    assert!(placeholders.granular_permissions_table.contains("Project"));

    let mut md_files: Vec<std::path::PathBuf> = Vec::new();
    for category_entry in std::fs::read_dir(&en_root)? {
        let cat_path = category_entry?.path();
        if !cat_path.is_dir() {
            continue;
        }
        for page_entry in std::fs::read_dir(&cat_path)? {
            let page_path = page_entry?.path();
            if page_path.extension().and_then(|e| e.to_str()) == Some("md") {
                md_files.push(page_path);
            }
        }
    }
    md_files.sort();
    assert!(
        md_files.len() > 200,
        "expected full docs corpus, got {}",
        md_files.len()
    );

    let mut mermaid_count = 0usize;
    let mut cards_count = 0usize;
    let mut steps_count = 0usize;
    let mut tabs_count = 0usize;
    let mut code_copy_count = 0usize;
    let mut screen_img_count = 0usize;

    for file in &md_files {
        let raw = std::fs::read_to_string(file)?;
        let html = render_docs_markdown(
            &raw,
            "en",
            "en",
            &placeholders,
            &screens,
            locales.get("en"),
            None,
        );
        let prose = strip_code_and_pre_html(&html);
        for raw_marker in [
            ":::cards",
            ":::steps",
            ":::tabs",
            ":::details",
            ":::note",
            ":::tip",
            ":::info",
            ":::important",
            ":::warning",
            ":::caution",
            ":::danger",
            "<p>@tab ",
            "[!NOTE]",
            "[!TIP]",
            "[!WARNING]",
            "[!IMPORTANT]",
            "[!CAUTION]",
            "src=\"screen:",
            "{{PROBE_IMAGE_TAG}}",
            "{{CLI_RESOURCE_COMMANDS}}",
            "{{AZURE_STREAM_KEPT_METRICS}}",
            "{{PERMISSION_ROLE_TABLES}}",
            "{{PERMISSION_GRANULAR_TABLES}}",
            "{{IP_WHITELIST}}",
        ] {
            assert!(
                !prose.contains(raw_marker),
                "leftover marker `{raw_marker}` in rendered {}",
                file.display()
            );
        }
        if html.contains(r#"<div class="mermaid">"#) {
            mermaid_count += 1;
        }
        if html.contains(r#"<div class="docs-cards">"#) {
            cards_count += 1;
        }
        if html.contains(r#"class="docs-steps"#) {
            steps_count += 1;
        }
        if html.contains(r#"class="docs-tabs""#) {
            tabs_count += 1;
        }
        if html.contains("data-copy-code") {
            code_copy_count += 1;
        }
        if html.contains(r#"class="docs-image docs-screen""#) {
            screen_img_count += 1;
        }
    }

    assert!(
        mermaid_count > 50,
        "expected mermaid diagrams, got {mermaid_count}"
    );
    assert!(
        cards_count > 100,
        "expected cards components, got {cards_count}"
    );
    assert!(
        steps_count > 50,
        "expected steps components, got {steps_count}"
    );
    assert!(
        tabs_count > 10,
        "expected tabs components, got {tabs_count}"
    );
    assert!(
        code_copy_count > 100,
        "expected code bars, got {code_copy_count}"
    );
    assert!(
        screen_img_count >= 10,
        "expected screen shots, got {screen_img_count}"
    );

    // DocsEngine::new auto-loads screens and glossary from content_root/static_root even when
    // callers pass DocsScreenManifest::default().
    let engine = DocsEngine::new(
        "https://oneuptime.test",
        nav(),
        DocsContentStore {
            content_root: Some(content_root),
            static_root: Some(static_root),
            ..DocsContentStore::default()
        },
        DocsPlaceholderContext::default(),
        DocsScreenManifest::default(),
        locales,
    );
    let glossary = engine.glossary_for("en");
    assert!(
        glossary.entries.len() >= 15,
        "expected real glossary terms, got {}",
        glossary.entries.len()
    );
    assert!(
        glossary
            .entries
            .iter()
            .any(|e| e.id == "monitor" && !e.definition.is_empty()),
        "expected Monitor glossary term"
    );
    Ok(())
}

/// What the server's Help and Support settings give every reader: here, GitHub hidden, no chat,
/// and the server's own help page.
#[derive(Debug)]
struct GitHubHidden;

#[async_trait::async_trait]
impl ou_frontend_host::site_links::DocsSiteLinksReader for GitHubHidden {
    async fn links(
        &self,
        _headers: &HeaderMap,
    ) -> Option<ou_frontend_host::site_links::DocsSiteLinks> {
        Some(ou_frontend_host::site_links::DocsSiteLinks {
            is_github_shown: false,
            chat: None,
            support_url: Some("https://help.acme.test/".to_string()),
        })
    }
}

/// The docs and the API reference follow the server's Help and Support settings (#10940): with
/// GitHub hidden, neither the header, the footer, "Edit on GitHub" nor a no's "Tell us on
/// GitHub" links to it, and a page whose answer would go nowhere does not ask "Was this page
/// helpful?".
#[tokio::test]
async fn pages_follow_the_servers_help_and_support_settings() -> TestResult {
    const GITHUB: &str = "github.com/oneuptime/oneuptime";
    let page = "/docs/en/monitor/api-monitor";
    // The docs' own nav, which links to no GitHub of its own.
    let nav = || {
        let mut nav = nav();
        nav.truncate(2);
        nav
    };

    // Without the settings, the links the pages always had.
    let mut engine = engine_with(nav(), &monitor_pages());
    engine.feedback_mode = "send".to_string();
    let always = get(&router(engine), page).await?;
    assert!(always.body.to_lowercase().contains(GITHUB));
    assert!(always.body.contains("data-feedback-github"));

    let mut engine = engine_with(nav(), &monitor_pages()).with_site_links(Arc::new(GitHubHidden));
    engine.feedback_mode = "send".to_string();
    let app = router(engine);
    let hidden = get(&app, page).await?;
    assert_eq!(hidden.status, StatusCode::OK);
    assert!(!hidden.body.to_lowercase().contains(GITHUB));
    assert!(!hidden.body.contains("data-feedback-github"));
    // Answers are still sent: the page still asks.
    assert!(hidden.body.contains(r#"data-feedback-mode="send""#));
    let not_found = get(&app, "/docs/en/monitor/no-such-page").await?;
    assert_eq!(not_found.status, StatusCode::NOT_FOUND);
    assert!(!not_found.body.to_lowercase().contains(GITHUB));

    // Nothing sent or kept, and no GitHub to tell: no question at all.
    let local =
        router(engine_with(nav(), &monitor_pages()).with_site_links(Arc::new(GitHubHidden)));
    let quiet = get(&local, page).await?;
    assert!(!quiet.body.contains("data-feedback-mode"));

    // The API reference's top bar: the server's help page, and neither GitHub nor a chat.
    let reference = Arc::new(
        ou_frontend_host::api_reference::ApiReferenceEngine::new(
            "https://oneuptime.test/",
            false,
            None,
        )
        .with_site_links(Arc::new(GitHubHidden)),
    );
    let links = reference.site_links(&HeaderMap::new()).await;
    let on_one_line = |page: String| page.split_whitespace().collect::<Vec<_>>().join(" ");
    let reference_page = reference
        .render_page_html("en", "introduction", links.as_ref())
        .await
        .map(on_one_line)
        .ok_or("no reference page")?;
    assert!(!reference_page.to_lowercase().contains(GITHUB));
    assert!(!reference_page.contains("data-reference-chat"));
    assert!(reference_page.contains(r#"data-reference-support href="https://help.acme.test/""#));
    let always = reference
        .render_page_html("en", "introduction", None)
        .await
        .map(on_one_line)
        .ok_or("no reference page")?;
    assert!(
        always.contains(r#"data-reference-github href="https://github.com/oneuptime/oneuptime""#)
    );
    assert!(always.contains(r#"data-reference-chat="oneuptime""#));
    Ok(())
}

/// Verifies `#16153`:
/// 1. `PostHogDocsAnalyticsSink` posts the exact `docs/feedback_given` and
///    `docs/search_found_nothing` JSON payloads to `{ANALYTICS_HOST}/capture/` with PII scrubbed,
///    anonymous UUID `distinct_id`, and `$process_person_profile: false`.
/// 2. Cloud-only search words are omitted on self-hosted editions.
/// 3. High-volume unauthenticated traffic keeps O(1) memory with no unbounded `Vec`.
/// 4. `/docs/static/*?v=<hash>` reuses `DocsStaticUrls`'s cached SHA-256 prefixes.
#[tokio::test]
async fn docs_analytics_posts_exact_posthog_payloads_and_caches_static_hashes() -> TestResult {
    let (tx, mut rx) = mpsc::unbounded_channel::<serde_json::Value>();
    let mock_posthog = Router::new().route(
        "/capture/",
        axum_post(move |Json(body): Json<serde_json::Value>| {
            let tx = tx.clone();
            async move {
                let _ = tx.send(body);
                StatusCode::OK
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let host = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(axum::serve(listener, mock_posthog).into_future());

    // 1. Cloud edition: feedback + found-nothing with PII scrubbed (keeping `k8s`).
    let sink = Arc::new(PostHogDocsAnalyticsSink::new(&host, "phc_test_key_123"));
    let cloud_app = router(
        engine_with(nav(), &monitor_pages())
            .with_edition(DocsEdition::Cloud)
            .with_analytics_sink(sink),
    );
    assert_eq!(
        post_json(
            &cloud_app,
            "/docs/feedback",
            r#"{"page":"monitor/api-monitor","isHelpful":false,"reason":"unclear","language":"es"}"#,
        )
        .await?
        .status,
        StatusCode::NO_CONTENT
    );
    let fb_payload = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await?
        .ok_or("missing feedback PostHog event")?;
    assert_eq!(fb_payload["api_key"], "phc_test_key_123");
    assert_eq!(fb_payload["event"], DOCS_FEEDBACK_GIVEN_EVENT);
    let fb_id = fb_payload["distinct_id"]
        .as_str()
        .ok_or("missing feedback distinct_id")?;
    assert!(Uuid::parse_str(fb_id).is_ok());
    assert_eq!(fb_payload["properties"]["source"], "oneuptime-docs");
    assert_eq!(fb_payload["properties"]["$process_person_profile"], false);
    assert_eq!(fb_payload["properties"]["page"], "monitor/api-monitor");
    assert_eq!(fb_payload["properties"]["is_helpful"], false);
    assert_eq!(fb_payload["properties"]["reason"], "unclear");
    assert_eq!(fb_payload["properties"]["edition"], "cloud");
    assert_eq!(fb_payload["properties"]["language"], "es");

    let raw_query = "alice@acme.com k8s 10.0.0.4 https://internal.example setup";
    assert_eq!(
        post_json(
            &cloud_app,
            "/docs/search/found-nothing",
            &serde_json::json!({ "query": raw_query, "language": "fr" }).to_string(),
        )
        .await?
        .status,
        StatusCode::NO_CONTENT
    );
    let search_payload = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await?
        .ok_or("missing search PostHog event")?;
    assert_eq!(search_payload["api_key"], "phc_test_key_123");
    assert_eq!(search_payload["event"], DOCS_SEARCH_FOUND_NOTHING_EVENT);
    let search_id = search_payload["distinct_id"]
        .as_str()
        .ok_or("missing search distinct_id")?;
    assert!(Uuid::parse_str(search_id).is_ok());
    assert_ne!(fb_id, search_id);
    assert_eq!(search_payload["properties"]["source"], "oneuptime-docs");
    assert_eq!(
        search_payload["properties"]["$process_person_profile"],
        false
    );
    assert_eq!(search_payload["properties"]["query"], "k8s setup");
    assert_eq!(
        search_payload["properties"]["query_length"],
        raw_query.len()
    );
    assert_eq!(search_payload["properties"]["edition"], "cloud");
    assert_eq!(search_payload["properties"]["language"], "fr");

    // 2. Non-Cloud edition omits Cloud-only `query` words while keeping `query_length`.
    let ent_sink = Arc::new(PostHogDocsAnalyticsSink::new(&host, "phc_ent_key"));
    let ent_app = router(
        engine_with(nav(), &monitor_pages())
            .with_edition(DocsEdition::Enterprise)
            .with_analytics_sink(ent_sink),
    );
    assert_eq!(
        post_json(
            &ent_app,
            "/docs/search/found-nothing",
            r#"{"query":"kubernetes ingress","language":"en"}"#,
        )
        .await?
        .status,
        StatusCode::NO_CONTENT
    );
    let ent_payload = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await?
        .ok_or("missing enterprise search PostHog event")?;
    assert_eq!(ent_payload["properties"]["edition"], "enterprise");
    assert_eq!(ent_payload["properties"]["query_length"], 18);
    assert!(ent_payload["properties"].get("query").is_none());

    server.abort();

    // 3. Constant-memory streaming: 10,000 unauthenticated POSTs do not accumulate in DocsEngine.
    let counter = Arc::new(CountingAnalyticsSink {
        count: AtomicUsize::new(0),
    });
    let flood_app = router(
        engine_with(nav(), &monitor_pages())
            .with_edition(DocsEdition::Cloud)
            .with_analytics_sink(Arc::clone(&counter) as Arc<dyn DocsAnalyticsSink>),
    );
    for _ in 0..10_000 {
        let resp = post_json(
            &flood_app,
            "/docs/search/found-nothing",
            r#"{"query":"helm chart"}"#,
        )
        .await?;
        assert_eq!(resp.status, StatusCode::NO_CONTENT);
    }
    assert_eq!(counter.count.load(Ordering::Relaxed), 10_000);

    // 4. Cached static asset SHA-256 lookup matches `?v=` and invalidates when file changes.
    let static_dir = tempfile::tempdir()?;
    std::fs::create_dir_all(static_dir.path().join("js"))?;
    let js_path = static_dir.path().join("js/docs.js");
    std::fs::write(&js_path, b"console.log('v1');")?;
    let hash_v1 = hex::encode(&Sha256::digest(b"console.log('v1');")[..6]);
    let static_app = router(DocsEngine::new(
        "https://oneuptime.com",
        nav(),
        DocsContentStore {
            content_root: None,
            static_root: Some(static_dir.path().to_path_buf()),
            memory_pages: HashMap::new(),
        },
        DocsPlaceholderContext::default(),
        DocsScreenManifest::default(),
        HashMap::new(),
    ));
    let hit = get(&static_app, &format!("/docs/static/js/docs.js?v={hash_v1}")).await?;
    assert_eq!(hit.status, StatusCode::OK);
    assert_eq!(
        hit.header("cache-control"),
        Some("public, max-age=31536000, immutable")
    );
    let wrong = get(&static_app, "/docs/static/js/docs.js?v=000000000000").await?;
    assert_eq!(wrong.header("cache-control"), Some("public, max-age=0"));

    // Updating the file changes its size/mtime stamp, invalidating the cached hash.
    std::fs::write(&js_path, b"console.log('version-two-updated');")?;
    let hash_v2 = hex::encode(&Sha256::digest(b"console.log('version-two-updated');")[..6]);
    let stale_v1 = get(&static_app, &format!("/docs/static/js/docs.js?v={hash_v1}")).await?;
    assert_eq!(stale_v1.header("cache-control"), Some("public, max-age=0"));
    let hit_v2 = get(&static_app, &format!("/docs/static/js/docs.js?v={hash_v2}")).await?;
    assert_eq!(
        hit_v2.header("cache-control"),
        Some("public, max-age=31536000, immutable")
    );
    Ok(())
}

/// Issue #16187 (1/4): `DocsPlaceholderContext::render_placeholders_for_locale` localizes
/// permission tables and CLI resource command tables for the page's language across HTML
/// pages and `/docs/as-markdown/*`, while keeping Azure stream kept metrics language-neutral.
#[tokio::test]
async fn localized_placeholders_translate_permission_and_cli_tables_for_page_language() -> TestResult
{
    let mut fr_ui = HashMap::new();
    fr_ui.insert("permissionsColRole".to_string(), "Rôle".to_string());
    fr_ui.insert(
        "permissionsColPermission".to_string(),
        "Autorisation".to_string(),
    );
    fr_ui.insert("permissionsColKey".to_string(), "Clé".to_string());
    fr_ui.insert("permissionsColScope".to_string(), "Portée".to_string());
    fr_ui.insert("permissionsColLabels".to_string(), "Étiquettes".to_string());
    fr_ui.insert(
        "permissionsColDescription".to_string(),
        "Description".to_string(),
    );
    fr_ui.insert(
        "permissionsScopeSelectable".to_string(),
        "Sélectionnable".to_string(),
    );
    fr_ui.insert(
        "permissionsScopeProjectWide".to_string(),
        "Tout le projet".to_string(),
    );
    fr_ui.insert("permissionsYes".to_string(), "Oui".to_string());
    fr_ui.insert("permissionsNo".to_string(), "Non".to_string());
    fr_ui.insert("cliResourcesColCommand".to_string(), "Commande".to_string());
    fr_ui.insert(
        "cliResourcesColResource".to_string(),
        "Ressource".to_string(),
    );
    fr_ui.insert(
        "cliResourcesColSubcommands".to_string(),
        "Sous-commandes".to_string(),
    );
    let locales = HashMap::from([(
        "fr".to_string(),
        DocsLocaleStrings {
            ui: fr_ui,
            ..DocsLocaleStrings::default()
        },
    )]);

    let page_md = "# Permissions and CLI\n\n\
        {{PERMISSION_ROLE_TABLES}}\n\n\
        {{PERMISSION_GRANULAR_TABLES}}\n\n\
        {{CLI_RESOURCE_COMMANDS}}\n\n\
        {{AZURE_STREAM_KEPT_METRICS}}\n";
    let mut memory_pages = HashMap::new();
    memory_pages.insert(
        ("en".to_string(), "guides/perms".to_string()),
        page_md.to_string(),
    );
    memory_pages.insert(
        ("fr".to_string(), "guides/perms".to_string()),
        page_md.to_string(),
    );
    let nav_groups = vec![group(
        "Guides",
        "Guides",
        vec![link("Permissions", "/docs/guides/perms", false)],
    )];
    let app = router(DocsEngine::new(
        "https://oneuptime.com",
        nav_groups,
        DocsContentStore {
            content_root: None,
            static_root: None,
            memory_pages,
        },
        DocsPlaceholderContext::default(),
        DocsScreenManifest::default(),
        locales,
    ));

    // HTML rendering in French translates permission & CLI table column headers.
    let fr_html = get(&app, "/docs/fr/guides/perms").await?;
    assert_eq!(fr_html.status, StatusCode::OK);
    assert!(fr_html.body.contains("<th>Rôle</th>"));
    assert!(fr_html.body.contains("<th>Portée</th>"));
    assert!(fr_html.body.contains("<th>Commande</th>"));
    assert!(fr_html.body.contains("<th>Sous-commandes</th>"));

    // Raw markdown endpoint in French also localizes placeholders.
    let fr_md = get(&app, "/docs/as-markdown/fr/guides/perms").await?;
    assert_eq!(fr_md.status, StatusCode::OK);
    assert!(fr_md.body.contains("| Rôle |"));
    assert!(fr_md
        .body
        .contains("| Commande | Ressource | Sous-commandes |"));
    assert!(fr_md.body.contains("| Oui |") || fr_md.body.contains("| Non |"));

    // English retains English chrome, and Azure stream metrics stay identical in both locales.
    let en_md = get(&app, "/docs/as-markdown/en/guides/perms").await?;
    assert_eq!(en_md.status, StatusCode::OK);
    assert!(en_md.body.contains("| Role |"));
    assert!(en_md.body.contains("| Command | Resource | Subcommands |"));
    assert!(!en_md.body.contains("| Commande |"));
    assert!(en_md.body.contains("Microsoft.Compute/virtualMachines"));
    assert!(fr_md.body.contains("Microsoft.Compute/virtualMachines"));
    Ok(())
}

/// Issue #16187 (2/4): `/docs/static/*` emits `ETag`, `Last-Modified`, conditional `304`,
/// `Accept-Ranges` + `Range` (`206` / `416`) + `If-Range`, and redirects directories to add `/`.
#[tokio::test]
async fn docs_static_assets_support_etag_last_modified_304_ranges_and_dir_redirect() -> TestResult {
    let dir = tempfile::tempdir()?;
    std::fs::create_dir_all(dir.path().join("css"))?;
    std::fs::create_dir_all(dir.path().join("images"))?;
    let css_bytes = b"body { color: #111; }";
    std::fs::write(dir.path().join("css/docs.css"), css_bytes)?;
    std::fs::write(dir.path().join("css/docs.css.gz"), b"gz-payload")?;
    std::fs::write(dir.path().join("css/docs.css.br"), b"br-payload")?;
    std::fs::write(dir.path().join("images/raw.bin"), b"0123456789abcdef")?;

    let app = router(DocsEngine::new(
        "https://oneuptime.com",
        nav(),
        DocsContentStore {
            content_root: None,
            static_root: Some(dir.path().to_path_buf()),
            memory_pages: HashMap::new(),
        },
        DocsPlaceholderContext::default(),
        DocsScreenManifest::default(),
        HashMap::new(),
    ));

    // Identity, gzip, and brotli each emit distinct strong ETags + Last-Modified + Accept-Ranges.
    let plain = get(&app, "/docs/static/css/docs.css").await?;
    assert_eq!(plain.status, StatusCode::OK);
    let plain_etag = plain
        .header("etag")
        .ok_or("missing plain ETag")?
        .to_string();
    let last_mod = plain
        .header("last-modified")
        .ok_or("missing Last-Modified")?
        .to_string();
    assert!(last_mod.ends_with(" GMT"), "{last_mod}");
    assert_eq!(plain.header("accept-ranges"), Some("bytes"));
    assert_eq!(plain.header("vary"), Some("Accept-Encoding"));

    let gzip = get_with(
        &app,
        "/docs/static/css/docs.css",
        header::ACCEPT_ENCODING,
        "gzip",
    )
    .await?;
    assert_eq!(gzip.status, StatusCode::OK);
    let gzip_etag = gzip.header("etag").ok_or("missing gzip ETag")?.to_string();
    assert!(gzip_etag.ends_with("-gzip\""), "{gzip_etag}");

    let br = get_with(
        &app,
        "/docs/static/css/docs.css",
        header::ACCEPT_ENCODING,
        "br, gzip",
    )
    .await?;
    assert_eq!(br.status, StatusCode::OK);
    let br_etag = br.header("etag").ok_or("missing br ETag")?.to_string();
    assert!(br_etag.ends_with("-br\""), "{br_etag}");
    assert_ne!(plain_etag, gzip_etag);
    assert_ne!(gzip_etag, br_etag);

    // Conditional 304 via If-None-Match (exact, weak W/, and *) and If-Modified-Since.
    let nm_exact = get_with(
        &app,
        "/docs/static/css/docs.css",
        header::IF_NONE_MATCH,
        &plain_etag,
    )
    .await?;
    assert_eq!(nm_exact.status, StatusCode::NOT_MODIFIED);
    assert!(nm_exact.body.is_empty());

    let nm_weak = get_with(
        &app,
        "/docs/static/css/docs.css",
        header::IF_NONE_MATCH,
        &format!("W/{plain_etag}"),
    )
    .await?;
    assert_eq!(nm_weak.status, StatusCode::NOT_MODIFIED);

    let nm_star = get_with(
        &app,
        "/docs/static/css/docs.css",
        header::IF_NONE_MATCH,
        "*",
    )
    .await?;
    assert_eq!(nm_star.status, StatusCode::NOT_MODIFIED);

    let ims_hit = get_with(
        &app,
        "/docs/static/css/docs.css",
        header::IF_MODIFIED_SINCE,
        &last_mod,
    )
    .await?;
    assert_eq!(ims_hit.status, StatusCode::NOT_MODIFIED);

    let ims_miss = get_with(
        &app,
        "/docs/static/css/docs.css",
        header::IF_MODIFIED_SINCE,
        "Thu, 01 Jan 1970 00:00:00 GMT",
    )
    .await?;
    assert_eq!(ims_miss.status, StatusCode::OK);

    // RFC 9110 §13.1.3: mismatching If-None-Match overrides matching If-Modified-Since.
    let req_override = Request::builder()
        .method(Method::GET)
        .uri("/docs/static/css/docs.css")
        .header(header::IF_NONE_MATCH, "\"other\"")
        .header(header::IF_MODIFIED_SINCE, &last_mod)
        .body(Body::empty())?;
    let override_resp = send(&app, req_override).await?;
    assert_eq!(override_resp.status, StatusCode::OK);

    // Byte Range requests: prefix, suffix, open-ended, If-Range match/mismatch, and 416.
    let bin = get(&app, "/docs/static/images/raw.bin").await?;
    let bin_etag = bin.header("etag").ok_or("missing bin ETag")?.to_string();

    let partial = get_with(
        &app,
        "/docs/static/images/raw.bin",
        header::RANGE,
        "bytes=0-3",
    )
    .await?;
    assert_eq!(partial.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(partial.header("content-range"), Some("bytes 0-3/16"));
    assert_eq!(partial.body, "0123");

    let suffix = get_with(
        &app,
        "/docs/static/images/raw.bin",
        header::RANGE,
        "bytes=-4",
    )
    .await?;
    assert_eq!(suffix.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(suffix.header("content-range"), Some("bytes 12-15/16"));
    assert_eq!(suffix.body, "cdef");

    let open = get_with(
        &app,
        "/docs/static/images/raw.bin",
        header::RANGE,
        "bytes=10-",
    )
    .await?;
    assert_eq!(open.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(open.header("content-range"), Some("bytes 10-15/16"));
    assert_eq!(open.body, "abcdef");

    let if_range_ok = send(
        &app,
        Request::builder()
            .method(Method::GET)
            .uri("/docs/static/images/raw.bin")
            .header(header::RANGE, "bytes=2-5")
            .header(header::IF_RANGE, &bin_etag)
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(if_range_ok.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(if_range_ok.body, "2345");

    // Weak or mismatched If-Range falls back to full 200 OK.
    let if_range_weak = send(
        &app,
        Request::builder()
            .method(Method::GET)
            .uri("/docs/static/images/raw.bin")
            .header(header::RANGE, "bytes=2-5")
            .header(header::IF_RANGE, format!("W/{bin_etag}"))
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(if_range_weak.status, StatusCode::OK);
    assert_eq!(if_range_weak.body, "0123456789abcdef");

    let unsatisfiable = get_with(
        &app,
        "/docs/static/images/raw.bin",
        header::RANGE,
        "bytes=999-",
    )
    .await?;
    assert_eq!(unsatisfiable.status, StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(unsatisfiable.header("content-range"), Some("bytes */16"));

    // Directory without trailing slash redirects 301 preserving query; with slash serves index.html or 404.
    let dir_redirect = get(&app, "/docs/static/css?from=test").await?;
    assert_eq!(dir_redirect.status, StatusCode::MOVED_PERMANENTLY);
    assert_eq!(
        dir_redirect.header("location"),
        Some("/docs/static/css/?from=test")
    );
    let dir_no_index = get(&app, "/docs/static/css/").await?;
    assert_eq!(dir_no_index.status, StatusCode::NOT_FOUND);
    std::fs::write(dir.path().join("css/index.html"), "<h1>CSS</h1>")?;
    let dir_index = get(&app, "/docs/static/css/").await?;
    assert_eq!(dir_index.status, StatusCode::OK);
    assert_eq!(dir_index.body, "<h1>CSS</h1>");
    Ok(())
}

/// Issue #16187 (3/4): Docs search applies per-word IDF weights, BM25 section-length
/// normalization, and usage-weighted prefix matching (`DocsSearch.ts` parity).
#[tokio::test]
async fn docs_search_applies_idf_and_bm25_section_length_normalization() -> TestResult {
    // 1. Per-word IDF: rare term outranks ubiquitous term on partial multi-word queries.
    let common = "# A page\n\nThis mentions commonword once.\n";
    let mut pages: Vec<(String, String)> = (1..=6)
        .map(|i| (format!("Page {i}"), format!("/docs/guides/page-{i}")))
        .collect();
    pages.push(("Common Notes".into(), "/docs/guides/common".into()));
    let mut listed: Vec<(&str, &str, bool, &str)> = pages
        .iter()
        .map(|(title, url)| (title.as_str(), url.as_str(), false, common))
        .collect();
    listed.push((
        "Collector Notes",
        "/docs/guides/collector",
        false,
        "# Collector Notes\n\nThis mentions raretelemetryword once.\n",
    ));
    let idf = guides(&listed)
        .search("commonword raretelemetryword", "en", Some(5))
        .await?;
    assert_eq!(
        idf.results.first().map(|result| result.url.as_str()),
        Some("/docs/en/guides/collector"),
        "rare term (high IDF) must outrank ubiquitous term: {:?}",
        idf.results
    );

    // 2. BM25 section-length normalization: short focused section beats long noisy section
    // with the same occurrence count.
    let long_noise = "alpha beta gamma delta epsilon zeta eta theta iota kappa ".repeat(30);
    let release = format!(
        "# Release Guide\n\n\
        ## Long Release Notes\n{long_noise}canaryflag {long_noise}\n\n\
        ## Focused Canary\nEnable canaryflag here.\n"
    );
    let bm25 = guides(&[("Release Guide", "/docs/guides/release", false, &release)])
        .search("canaryflag", "en", Some(5))
        .await?;
    let sections: Vec<&str> = bm25
        .results
        .iter()
        .filter(|r| r.is_section)
        .map(|r| r.title.as_str())
        .collect();
    assert_eq!(
        sections.first().copied(),
        Some("Focused Canary"),
        "short focused section must beat long padded section: {sections:?}"
    );
    Ok(())
}

/// Issue #16187 (4/4): French NBSP insertion enforces `NoBreakSpaces.ts` word+mark boundaries,
/// collapses runs of breaking spaces, preserves U+2007 figure space, handles HTML entities and
/// single guillemets, treats non-tag `<` as text, and skips `kbd`/`samp`/`script`/`style`/
/// `textarea`/HTML comments verbatim.
#[test]
fn french_nbsp_matches_node_boundaries_and_protected_html_elements() {
    // Non-French punctuation contexts keep their plain space.
    assert_eq!(
        apply_french_nbsp_in_html("Essayez !, @, # ou $"),
        "Essayez !, @, # ou $"
    );
    assert_eq!(
        apply_french_nbsp_in_html("MR !{{number}}"),
        "MR !{{number}}"
    );
    assert_eq!(apply_french_nbsp_in_html("à :{{minute}}"), "à :{{minute}}");
    assert_eq!(
        apply_french_nbsp_in_html("texte, ? un caractère"),
        "texte, ? un caractère"
    );

    // Runs of breaking spaces collapse to one no-break space; U+2007 figure space is untouched.
    assert_eq!(apply_french_nbsp_in_html("Oui   !"), "Oui\u{202F}!");
    assert_eq!(apply_french_nbsp_in_html("Oui\u{2002}?"), "Oui\u{202F}?");
    assert_eq!(apply_french_nbsp_in_html("100\u{2007}?"), "100\u{2007}?");

    // HTML entities in BEFORE_A_MARK, single guillemets, and non-tag `<`.
    assert_eq!(
        apply_french_nbsp_in_html("&quot; : fin"),
        "&quot;\u{00A0}: fin"
    );
    assert_eq!(apply_french_nbsp_in_html("&#34; !"), "&#34;\u{202F}!");
    assert_eq!(
        apply_french_nbsp_in_html("‹ bonjour ›"),
        "‹\u{00A0}bonjour\u{00A0}›"
    );
    assert_eq!(apply_french_nbsp_in_html("a < 5 : ok"), "a < 5\u{00A0}: ok");

    // Protected elements and comments remain completely verbatim.
    let protected = concat!(
        "<kbd>Ctrl : C</kbd>",
        "<samp>status : ok !</samp>",
        "<script>const x = a ? b : c;</script>",
        "<style>.btn : hover { color: red; }</style>",
        "<textarea>texte : brut !</textarea>",
        "<!-- commentaire : ! ? -->",
        "<p>Fin !</p>"
    );
    let expected = concat!(
        "<kbd>Ctrl : C</kbd>",
        "<samp>status : ok !</samp>",
        "<script>const x = a ? b : c;</script>",
        "<style>.btn : hover { color: red; }</style>",
        "<textarea>texte : brut !</textarea>",
        "<!-- commentaire : ! ? -->",
        "<p>Fin\u{202F}!</p>"
    );
    assert_eq!(apply_french_nbsp_in_html(protected), expected);
}

#[test]
fn docs_extensions_containers_code_languages_tables_media_and_alerts() {
    assert_eq!(docs_tab_key("<span>Linux</span>  <b>CLI</b>"), "linux cli");
    assert!(docs_safe_url("javascript:alert(1)", false).is_none());
    assert!(docs_safe_url("data:text/html,hi", true).is_none());
    assert!(docs_safe_url("data:image/png;base64,AA==", true).is_some());

    let unknown_callout = render_docs_callout("unknown-kind", None, "<p>Body</p>", None);
    assert!(unknown_callout.contains("docs-callout--note"));
    assert!(unknown_callout.contains("Note"));

    let mut md = String::new();
    for lang in [
        "apache",
        "bash",
        "c",
        "cpp",
        "csharp",
        "css",
        "diff",
        "dns",
        "docker",
        "dockerfile",
        "go",
        "graphql",
        "groovy",
        "hcl",
        "html",
        "http",
        "ini",
        "java",
        "javascript",
        "js",
        "json",
        "jsx",
        "kotlin",
        "lua",
        "makefile",
        "markdown",
        "md",
        "nginx",
        "perl",
        "php",
        "powershell",
        "proto",
        "py",
        "python",
        "r",
        "rb",
        "ruby",
        "rust",
        "scala",
        "sh",
        "shell",
        "zsh",
        "sql",
        "swift",
        "terraform",
        "toml",
        "ts",
        "typescript",
        "tsx",
        "xml",
        "yaml",
        "yml",
        "unknownlang",
    ] {
        md.push_str(&format!("```{lang} title='File {lang}'\nx = 1\n```\n\n"));
    }
    md.push_str(
        r#"```
plain code block
```

```mermaid title="Request Flow"
graph LR; A-->B;
```

    indented_code_block()

```backtick`invalid-info

:::
:::unknown
:::notebad
:::note Unclosed container stays plain

:::details
Default summary details body.
:::

:::steps
Intro before steps.

### Step One
Body one.

### Step Two
:::

:::steps
Just a list without headings.
:::

:::tabs
No tab lines here.
:::

:::tabs
Intro before tabs.
@tabbad
@tab <span>First</span>
Body first.
@tab Empty
:::

:::cards
Intro extra paragraph.

- **[Bold Card](https://example.com/a(1))** — External card with nested parens
  Indented continuation

  Blank-line continuation
- *[Italic Card](/docs/intro/start)*: Internal card
- Prefix before [Escaped \[Title\]](/docs/intro/a) — Suffix after
- [NoDesc](/docs/intro/b)
- Static card without any link
- [Unsafe](javascript:alert(1))
- [Nested [Inner] Link](/docs/intro/nested)
- [Unclosed paren](/docs/intro/unclosed
- [Broken link without closing

Trailing extra paragraph.
:::

| Left | Center | Right | Plain |
| :--- | :----: | ----: | ----- |
| a | b | c | d |

---

## Heading with [**Bold External**](https://example.com "Hover Title") and ![img](https://example.com/a.png) and `code`
soft break line

[Unsafe Inline](javascript:alert(1))

![Missing screen](screen:does-not-exist)
![Demo clip](https://cdn.example.com/demo.mp4 "Clip Title")
![](https://cdn.example.com/no-alt.webm)
![Bad video](javascript:evil.mp4)
![Bad img](javascript:evil.png)

> [!NOTE]

> **Warning:** Legacy warning text.

> **NotACallout:** Stays plain blockquote.

> Plain quote
> > Nested quote

Long inline code: `very_long_identifier.with_slashes/and&amp;entity_token`.
"#,
    );

    let html =
        render_docs_markdown_extensions(&md, "en", "en", &DocsScreenManifest::default(), None);
    assert!(html.contains("docs-diagram__caption\">Request Flow"));
    assert!(html.contains("docs-code__title\">File rust"));
    assert!(html.contains("nohighlight"));
    assert!(html.contains("indented_code_block()"));
    assert!(html.contains("docs-details__summary"));
    assert!(html.contains("docs-steps--list"));
    assert!(html.contains("docs-tabs__panel"));
    assert!(html.contains("docs-cards__extra"));
    assert!(html.contains("docs-card--static"));
    assert!(html.contains("target=\"_blank\""));
    assert!(html.contains("style=\"text-align:left\""));
    assert!(html.contains("style=\"text-align:center\""));
    assert!(html.contains("style=\"text-align:right\""));
    assert!(html.contains("<hr class=\"docs-hr\" />"));
    assert!(html.contains("title=\"Hover Title\""));
    assert!(html.contains("<video src=\"https://cdn.example.com/demo.mp4\""));
    assert!(html.contains("aria-label=\"Video\""));
    assert!(html.contains("docs-callout--warning"));
    assert!(html.contains("<wbr>"));
}

#[tokio::test]
async fn docs_placeholders_glossary_analytics_feedback_and_markdown_edge_cases() -> TestResult {
    ou_testkit::trace_everything();

    // 1. Glossary parsing + content-root loading + screen manifest + runtime placeholder context.
    let en_glossary = r#"# Glossary

## Core

### Monitor
Checks an [endpoint](/docs/monitor/overview) and records its [unclosed status.

```yaml
ignore: this fence
```

Also called **Synthetic Check**, `uptime-check`, **unclosed, `unclosed [See Monitor](/docs/monitor/overview) and [broken.

### LinkOnly
[Only Link](/docs/only)

### PlainTerm
A term without any cross-links.
"#;
    let de_glossary = r#"# Glossar

## Kern

### Ueberwachung
Prueft einen [Endpunkt](/docs/monitor/overview) mit [offen Status und prueft Erreichbarkeit laufend.

Auch **Synthetischer Check**, `uptime-check`, **offen, `offen [Mehr](/docs/monitor/overview) und [kaputt.

### NurLink
[Nur Link](/docs/only)

### EinfacherBegriff
Ein Begriff ohne Verweise in der deutschen Fassung.
"#;
    let parsed = parse_glossary_entries(en_glossary, de_glossary, "de").ok_or("parsed glossary")?;
    assert_eq!(parsed.len(), 3);
    assert_eq!(
        parsed[0].also_called,
        vec!["Synthetischer Check", "uptime-check"]
    );
    assert_eq!(parsed[1].definition, "");
    assert_eq!(parsed[2].links.len(), 0);
    // Unsupported language falls back to default "en".
    let fallback_lang = parse_glossary_entries(en_glossary, en_glossary, "zz").ok_or("fallback")?;
    assert!(fallback_lang[0].url.starts_with("/docs/en/"));
    // Mismatched term counts or empty glossary return None.
    assert!(parse_glossary_entries(en_glossary, "### OnlyOne\nDesc\n", "de").is_none());
    assert!(parse_glossary_entries("", "", "en").is_none());

    let tmp = tempfile::tempdir()?;
    assert!(load_glossaries_from_content_root(tmp.path()).is_empty());
    let en_dir = tmp.path().join("en/introduction");
    let de_dir = tmp.path().join("de/introduction");
    std::fs::create_dir_all(&en_dir)?;
    std::fs::create_dir_all(&de_dir)?;
    std::fs::write(en_dir.join("glossary.md"), "# Empty\n")?;
    assert!(load_glossaries_from_content_root(tmp.path()).is_empty());
    std::fs::write(en_dir.join("glossary.md"), en_glossary)?;
    std::fs::write(de_dir.join("glossary.md"), de_glossary)?;
    let loaded = load_glossaries_from_content_root(tmp.path());
    assert!(loaded.contains_key("en"));
    assert!(loaded.contains_key("de"));

    let screens_dir = tmp.path().join("images/screens");
    std::fs::create_dir_all(&screens_dir)?;
    std::fs::write(screens_dir.join("manifest.json"), "{not-valid-json")?;
    assert!(load_screen_manifest_from_static_root(tmp.path())
        .shots
        .is_empty());

    assert!(!resolve_runtime_app_version().is_empty());
    let runtime_ctx = build_runtime_placeholder_context();
    assert!(!runtime_ctx.app_version.is_empty());

    // 2. DocsEdition, token normalization, search PII scrubbing, PostHog sink error & backpressure paths.
    assert_eq!(DocsEdition::Community.as_str(), "community");
    let all_pii_event =
        DocsAnalyticsEvent::search_found_nothing("alice@example.com", 17, "en", DocsEdition::Cloud);
    assert!(!all_pii_event.properties.contains_key("query"));
    assert_eq!(
        DocsEdition::from_env(&EnvSource::from_pairs([("BILLING_ENABLED", "true")])),
        DocsEdition::Cloud
    );
    // Regression check: unregistered `IS_BILLING_ENABLED` must not trigger Cloud edition.
    assert_eq!(
        DocsEdition::from_env(&EnvSource::from_pairs([("IS_BILLING_ENABLED", "true")])),
        DocsEdition::Community
    );
    assert_eq!(
        DocsEdition::from_env(&EnvSource::from_pairs([(
            "ONEUPTIME_EDITION",
            "enterprise"
        )])),
        DocsEdition::Enterprise
    );
    assert_eq!(
        DocsEdition::from_env(&EnvSource::default()),
        DocsEdition::Community
    );
    assert_eq!(
        to_product_event_token("Hello World! /a-b.c_d", 60),
        "hello_world__/a-b.c_d"
    );

    let cloud_event =
        DocsAnalyticsEvent::search_found_nothing("webhook retries", 15, "en", DocsEdition::Cloud);
    assert_eq!(
        cloud_event.properties.get("query").and_then(|v| v.as_str()),
        Some("webhook retries")
    );
    assert_eq!(
        scrub_search_query_pii("check api.example.com alerts"),
        "check alerts"
    );
    let long_scrubbed =
        scrub_search_query_pii("alpha beta gamma delta epsilon zeta eta theta iota kappa lambda");
    assert!(long_scrubbed.len() <= 40);
    assert!(!long_scrubbed.ends_with(' '));

    assert!(PostHogDocsAnalyticsSink::from_env(&EnvSource::default()).is_none());
    let env_sink = PostHogDocsAnalyticsSink::from_env(&EnvSource::from_pairs([
        ("ANALYTICS_KEY", "phc_test"),
        ("ANALYTICS_HOST", "https://posthog.example.test/"),
    ]))
    .ok_or("env sink")?;
    assert_eq!(
        env_sink.capture_url(),
        "https://posthog.example.test/capture/"
    );

    // Mock PostHog returning 500 + slow path to trigger semaphore drop warning.
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let mock = Router::new().route(
        "/capture/",
        axum_post(|| async {
            tokio::time::sleep(Duration::from_millis(80)).await;
            StatusCode::INTERNAL_SERVER_ERROR
        }),
    );
    let server = tokio::spawn(axum::serve(listener, mock).into_future());

    let sink = PostHogDocsAnalyticsSink::with_max_in_flight(format!("http://{addr}"), "phc_k", 1);
    sink.capture(cloud_event.clone()).await;
    // Immediately send a second event while permit 1/1 is held -> triggers backpressure drop branch.
    sink.capture(cloud_event.clone()).await;
    tokio::time::sleep(Duration::from_millis(160)).await;
    server.abort();

    // Closed port triggers network error branch.
    let closed_listener = TcpListener::bind("127.0.0.1:0").await?;
    let closed_addr = closed_listener.local_addr()?;
    drop(closed_listener);
    let dead_sink = PostHogDocsAnalyticsSink::new(format!("http://{closed_addr}"), "phc_k");
    dead_sink.capture(cloud_event).await;
    tokio::time::sleep(Duration::from_millis(80)).await;

    // 3. French NBSP unclosed HTML / entity edge cases.
    assert_eq!(
        apply_french_nbsp_in_html("<!-- unclosed : ok"),
        "<!-- unclosed\u{00A0}: ok"
    );
    assert_eq!(
        apply_french_nbsp_in_html("<pre>unclosed : ok"),
        "<pre>unclosed\u{00A0}: ok"
    );
    assert_eq!(
        apply_french_nbsp_in_html("<pre>x : y</pre   > fin !"),
        "<pre>x : y</pre   > fin\u{202F}!"
    );
    assert_eq!(
        apply_french_nbsp_in_html("<span unclosed : ok"),
        "<span unclosed\u{00A0}: ok"
    );
    assert_eq!(apply_french_nbsp_in_html(" : debut"), " : debut");
    assert_eq!(apply_french_nbsp_in_html("foo; : bar"), "foo; : bar");

    // 4. PgDocsFeedbackStore Debug, cache hit, invalid answer rejection, and closed-pool error paths.
    if let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? {
        let store = PgDocsFeedbackStore::new(pool.clone(), "18.8.0");
        let debug_str = format!("{store:?}");
        assert!(debug_str.contains("PgDocsFeedbackStore"));
        assert!(debug_str.contains("18.8.0"));
        let first = store.is_kept().await;
        let cached = store.is_kept().await;
        assert_eq!(first, cached);
        let invalid = DocsFeedbackAnswer {
            page: String::new(),
            is_helpful: true,
            reason: None,
            language: "en".to_string(),
        };
        assert!(!store.keep(&invalid).await);

        // Enable keepDocsFeedback, warm cache = true, then close pool so INSERT hits error branch.
        sqlx::query(r#"UPDATE "GlobalConfig" SET "keepDocsFeedback" = true WHERE _id = $1"#)
            .bind(Uuid::nil())
            .execute(&pool)
            .await?;
        let store_fail_insert = PgDocsFeedbackStore::new(pool.clone(), "18.8.0");
        assert!(store_fail_insert.is_kept().await);
        pool.close().await;
        let valid = DocsFeedbackAnswer {
            page: "monitor/website-monitor".to_string(),
            is_helpful: false,
            reason: Some("unclear".to_string()),
            language: "en".to_string(),
        };
        assert!(!store_fail_insert.keep(&valid).await);
        let store_fail_read = PgDocsFeedbackStore::new(pool.clone(), "18.8.0");
        assert!(!store_fail_read.is_kept().await);
    }

    Ok(())
}
