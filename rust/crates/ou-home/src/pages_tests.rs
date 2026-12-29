//! What holds for every page of the site, asked of each page its sitemaps name: a page that is
//! added is asked too.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use ou_runtime::RuntimeState;
use regex_automata::meta::Regex;
use serde_json::Value;
use tower::ServiceExt;

use crate::catalog::home_catalog;
use crate::{build_home_router, HomeServerConfig, HomeState};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const HOME: &str = "https://oneuptime.com";
/// How many characters of a title a search result shows.
const TITLE_LENGTH: usize = 60;
/// Paths of oneuptime.com that other services answer.
const ANSWERED_ELSEWHERE: &[&str] = &[
    "/accounts",
    "/admin",
    "/api",
    "/blog/post",
    "/blog/tag",
    "/dashboard",
    "/heartbeat",
    "/mcp",
    "/otlp",
    "/reference",
    "/status-page",
    "/workflow",
];

/// A page as a visitor gets it.
struct Page {
    path: String,
    html: String,
}

fn repository(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .join(path)
}

/// The site with its own files, and no posts.
fn site() -> TestResult<Router> {
    let config = HomeServerConfig {
        static_dir: Some(repository("packages/Home/Static")),
        vendor_assets_dir: Some(repository("packages/Common/Static/Vendor")),
        brand_assets_dir: Some(repository("packages/Common/Static/Brand")),
        blog_root: repository("packages/Home/no-posts"),
        ..HomeServerConfig::default()
    };
    let runtime = RuntimeState::new("home", "OneUptime", "18.8.0", "test");
    runtime.gate().open();
    Ok(build_home_router(HomeState::new(config)?, runtime))
}

async fn answer(site: &Router, path: &str) -> TestResult<(StatusCode, Vec<u8>)> {
    let request = Request::builder().uri(path).body(Body::empty())?;
    let response = site.clone().oneshot(request).await?;
    let status = response.status();
    let body = response.into_body().collect().await?.to_bytes();
    Ok((status, body.to_vec()))
}

async fn status_following_redirects(site: &Router, path: &str) -> TestResult<StatusCode> {
    let mut current = path.to_owned();
    for _ in 0..5 {
        let request = Request::builder().uri(&current).body(Body::empty())?;
        let response = site.clone().oneshot(request).await?;
        let status = response.status();
        if !status.is_redirection() {
            return Ok(status);
        }
        let Some(location) = response
            .headers()
            .get(header::LOCATION)
            .and_then(|value| value.to_str().ok())
        else {
            return Ok(status);
        };
        let Some(next) = path_of(location) else {
            return Ok(status);
        };
        current = next.to_owned();
    }
    Ok(StatusCode::LOOP_DETECTED)
}

async fn text(site: &Router, path: &str) -> TestResult<String> {
    let (status, body) = answer(site, path).await?;
    assert_eq!(status, StatusCode::OK, "{path}");
    Ok(String::from_utf8(body)?)
}

/// What stands between `start` and the next `end` in `text`, each time.
fn between<'a>(text: &'a str, start: &'a str, end: &'a str) -> impl Iterator<Item = &'a str> {
    text.split(start)
        .skip(1)
        .filter_map(move |rest| rest.split_once(end).map(|(inner, _)| inner))
}

/// Every page the site's sitemaps name.
async fn pages(site: &Router) -> TestResult<Vec<Page>> {
    let mut pages = Vec::new();
    for sitemap in [
        "/sitemap-pages.xml",
        "/sitemap-compare.xml",
        "/sitemap-integrations.xml",
    ] {
        let named = text(site, sitemap).await?;
        for address in between(&named, "<loc>", "</loc>") {
            let path = address
                .strip_prefix(HOME)
                .ok_or_else(|| format!("{sitemap} names {address}"))?;
            let path = if path.is_empty() { "/" } else { path };
            pages.push(Page {
                path: path.to_owned(),
                html: text(site, path).await?,
            });
        }
    }
    assert!(pages.len() > 100, "{} pages", pages.len());
    Ok(pages)
}

/// The tags `name` of a page, each as it is written.
fn tags<'a>(html: &'a str, name: &str) -> Vec<&'a str> {
    let open = format!("<{name}");
    html.match_indices(&open)
        .filter_map(|(at, _)| {
            let rest = html.get(at + open.len()..)?;
            let ends_the_name = rest.starts_with(|next: char| next.is_whitespace() || next == '>');
            ends_the_name.then(|| rest.split_once('>').map_or(rest, |(tag, _)| tag))
        })
        .collect()
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let start = format!(" {name}=\"");
    let spaced = tag.replace(['\n', '\t'], " ");
    let value = between(&spaced, &start, "\"").next()?;
    Some(decoded(value))
}

fn decoded(text: &str) -> String {
    [
        ("&#39;", "'"),
        ("&#x27;", "'"),
        ("&quot;", "\""),
        ("&#34;", "\""),
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&amp;", "&"),
    ]
    .iter()
    .fold(text.to_owned(), |text, (written, meant)| {
        text.replace(written, meant)
    })
}

/// The value of the page's `<meta>` whose `kind` is `name`, each time it has one.
fn meta(page: &Page, kind: &str, name: &str) -> Vec<String> {
    tags(&page.html, "meta")
        .into_iter()
        .filter(|tag| attribute(tag, kind).as_deref() == Some(name))
        .filter_map(|tag| attribute(tag, "content"))
        .collect()
}

/// Everything in `value` that is a text.
fn texts(value: &Value) -> Vec<&str> {
    match value {
        Value::String(text) => vec![text],
        Value::Array(items) => items.iter().flat_map(texts).collect(),
        Value::Object(fields) => fields.values().flat_map(texts).collect(),
        _ => Vec::new(),
    }
}

#[tokio::test]
async fn each_page_has_a_title_a_description_and_a_preview_of_its_own() -> TestResult {
    let site = site()?;
    let mut wrong = Vec::new();
    let mut titles: BTreeMap<String, String> = BTreeMap::new();
    let mut descriptions: BTreeMap<String, String> = BTreeMap::new();
    for page in pages(&site).await? {
        let path = &page.path;
        match between(&page.html, "<title>", "</title>").collect::<Vec<_>>()[..] {
            [title] => {
                let title = decoded(title.trim());
                if path != "/blog" && title.chars().count() > TITLE_LENGTH {
                    wrong.push(format!("{path}: a search result cuts off \"{title}\""));
                }
                if let Some(other) = titles.insert(title.clone(), path.clone()) {
                    wrong.push(format!("{path}: has the title of {other}, \"{title}\""));
                }
            }
            ref many => wrong.push(format!("{path}: has {} titles", many.len())),
        }
        match &meta(&page, "name", "description")[..] {
            [description] => {
                if let Some(other) = descriptions.insert(description.clone(), path.clone()) {
                    wrong.push(format!("{path}: has the description of {other}"));
                }
            }
            many => wrong.push(format!("{path}: has {} descriptions", many.len())),
        }
        let canonical: Vec<String> = tags(&page.html, "link")
            .into_iter()
            .filter(|tag| attribute(tag, "rel").as_deref() == Some("canonical"))
            .filter_map(|tag| attribute(tag, "href"))
            .collect();
        let own = [format!("{HOME}{path}")];
        if canonical != own && !(path == "/" && canonical == [HOME]) {
            wrong.push(format!("{path}: says its address is {canonical:?}"));
        }
        if meta(&page, "name", "twitter:site") != ["@OneUptimeHQ"] {
            wrong.push(format!("{path}: names another account than the site's"));
        }
        let images = meta(&page, "property", "og:image");
        if images.len() != 1 {
            wrong.push(format!("{path}: has {} preview images", images.len()));
        }
        for image in images {
            let file = image.strip_prefix(HOME).unwrap_or(&image);
            if answer(&site, file).await?.0 != StatusCode::OK {
                wrong.push(format!("{path}: its preview image {image} is not there"));
            }
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn what_a_page_tells_search_engines_is_json_with_its_words_as_they_read() -> TestResult {
    let mut wrong = Vec::new();
    let mut blocks = 0;
    for page in pages(&site()?).await? {
        let start = "<script type=\"application/ld+json\"";
        for block in between(&page.html, start, "</script>") {
            blocks += 1;
            let json = block.split_once('>').map_or(block, |(_, json)| json);
            match serde_json::from_str::<Value>(json) {
                Err(error) => wrong.push(format!("{}: {error}", page.path)),
                Ok(value) => wrong.extend(
                    texts(&value)
                        .into_iter()
                        .filter(|text| decoded(text) != *text)
                        .map(|text| format!("{}: \"{text}\"", page.path)),
                ),
            }
        }
    }
    assert!(blocks > 100, "{blocks} blocks");
    assert_eq!(wrong, Vec::<String>::new());
    Ok(())
}

/// Where a link of the site leads within oneuptime.com, without its query and its place on the page.
fn path_of(link: &str) -> Option<&str> {
    let path = link.strip_prefix(HOME).unwrap_or(link);
    let path = path.split(['?', '#']).next()?;
    (path.starts_with('/') && !path.starts_with("//")).then_some(path)
}

fn is_or_is_under(path: &str, parent: &str) -> bool {
    path.strip_prefix(parent)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Whether the docs have a page at `path`.
fn is_a_page_of_the_docs(path: &str) -> bool {
    let page = path.trim_start_matches("/docs").trim_matches('/');
    let content = repository("packages/App/FeatureSet/Docs/Content/en");
    page.is_empty() || content.join(format!("{page}.md")).is_file()
}

#[tokio::test]
async fn each_link_and_each_file_of_a_page_leads_to_one_that_is_there() -> TestResult {
    let site = site()?;
    let mut leads_to: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for page in pages(&site).await? {
        let links = ["a", "link"].map(|name| (name, "href"));
        let files = ["img", "script", "source", "video"].map(|name| (name, "src"));
        for (name, from) in links.into_iter().chain(files) {
            for tag in tags(&page.html, name) {
                let Some(link) = attribute(tag, from) else {
                    continue;
                };
                if let Some(path) = path_of(&link) {
                    let named_by = leads_to.entry(path.to_owned()).or_default();
                    named_by.insert(page.path.clone());
                }
            }
        }
    }
    let mut wrong = Vec::new();
    for (path, named_by) in &leads_to {
        let is_there = if ANSWERED_ELSEWHERE
            .iter()
            .any(|parent| is_or_is_under(path, parent))
        {
            true
        } else if is_or_is_under(path, "/docs") {
            is_a_page_of_the_docs(path)
        } else {
            status_following_redirects(&site, path).await? == StatusCode::OK
        };
        if !is_there {
            wrong.push(format!("{path}: named by {:?}", named_by.first()));
        }
    }
    assert!(leads_to.len() > 200, "{} links", leads_to.len());
    assert_eq!(wrong, Vec::<String>::new());
    Ok(())
}

/// The files of `folder` that end in `ending`, one after another.
fn written_in(folder: &Path, ending: &str) -> TestResult<String> {
    let mut written = String::new();
    for entry in std::fs::read_dir(folder)? {
        let path = entry?.path();
        if path.is_dir() {
            written.push_str(&written_in(&path, ending)?);
        } else if path.to_string_lossy().ends_with(ending) {
            written.push_str(&std::fs::read_to_string(&path)?);
            written.push('\n');
        }
    }
    Ok(written)
}

/// The stylesheet is built from the classes these files write (`packages/Home/tailwind.config.ts`).
fn classes_of_the_stylesheet() -> TestResult<BTreeSet<String>> {
    let written = [
        written_in(&repository("rust/crates/ou-home/templates"), ".html.j2")?,
        written_in(&repository("packages/Home/Static/js"), ".js")?,
        std::fs::read_to_string(repository("packages/Home/tailwind.config.ts"))?,
        std::fs::read_to_string(repository(
            "packages/Common/Views/Partials/AnalyticsConsent.ejs",
        ))?,
    ]
    .join("\n");
    let mut classes = BTreeSet::new();
    for token in written.split(|end: char| end.is_whitespace() || "\"'`<>".contains(end)) {
        if token.is_empty() {
            continue;
        }
        classes.insert(token.to_owned());
        if let Some(selector) = token.strip_prefix('.') {
            if let Some(name) = selector.split([':', '{', ',', ';', ')', ']']).next() {
                if !name.is_empty() {
                    classes.insert(name.to_owned());
                }
            }
        }
    }
    Ok(classes)
}

#[tokio::test]
async fn the_stylesheet_is_built_with_every_class_of_every_page() -> TestResult {
    let known = classes_of_the_stylesheet()?;
    let mut unknown: BTreeMap<String, String> = BTreeMap::new();
    let mut rendered = pages(&site()?).await?;
    let blog_sample = "# Heading\n\n> Quote\n\n![Demo video](/img/demo.mp4)\n\n![Shot](/img/shot.png)\n\n| A | B |\n| :--- | ---: |\n| 1 | 2 |\n\n- item\n\n`code` and [link](https://oneuptime.com)\n";
    rendered.push(Page {
        path: "blog_markdown::render_blog_markdown_to_html".to_owned(),
        html: crate::blog_markdown::render_blog_markdown_to_html(blog_sample),
    });
    rendered.push(Page {
        path: "blog_markdown::render_blog_validation_markdown_to_html".to_owned(),
        html: crate::blog_markdown::render_blog_validation_markdown_to_html(blog_sample),
    });
    for page in rendered {
        for class in between(&page.html, " class=\"", "\"").flat_map(str::split_whitespace) {
            let class = decoded(class);
            // The highlighter's own stylesheet has these.
            let is_the_highlighters = class.starts_with("hljs") || class.starts_with("language-");
            if !is_the_highlighters && !known.contains(&class) {
                unknown.entry(class).or_insert_with(|| page.path.clone());
            }
        }
    }
    assert_eq!(unknown, BTreeMap::new());
    Ok(())
}

#[tokio::test]
async fn no_page_claims_what_is_no_longer_said() -> TestResult {
    let claims: Vec<Value> = serde_json::from_str(include_str!("../fixtures/retired_claims.json"))?;
    let mut retired = Vec::new();
    for claim in &claims {
        let field = |name: &str| claim[name].as_str().ok_or_else(|| format!("no {name}"));
        let pattern = Regex::new(&format!("(?i){}", field("pattern")?))?;
        assert!(pattern.is_match(field("example")?), "{claim}");
        retired.push((pattern, field("instead")?));
    }
    let site = site()?;
    let mut said = pages(&site).await?;
    for path in ["/llms.txt", "/llms-full.txt", "/data/claims.json"] {
        said.push(Page {
            path: path.to_owned(),
            html: text(&site, path).await?,
        });
    }
    let mut wrong = Vec::new();
    for page in &said {
        for (pattern, instead) in &retired {
            if let Some(claim) = pattern.find(&page.html) {
                let claim = page.html.get(claim.range()).unwrap_or_default();
                wrong.push(format!("{}: \"{claim}\", say \"{instead}\"", page.path));
            }
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
    Ok(())
}

/// The values.yaml of an air-gapped install is the one the chart's own suite renders and holds to
/// what the page says of it (`HelmChart/Tests/suites/air-gapped.sh`).
#[test]
fn the_air_gapped_values_are_the_ones_the_chart_is_tested_with() -> TestResult {
    let file = std::fs::read_to_string(repository("HelmChart/Tests/air-gapped-values.yaml"))?;
    let values: Vec<&str> = file.lines().filter(|line| !line.starts_with('#')).collect();
    let values = values.join("\n");
    assert!(values.contains("internetAccessCheckEnabled: false"));
    let air_gapped = &home_catalog().air_gapped;
    assert_eq!(air_gapped.hub["valuesYaml"].as_str(), Some(values.as_str()));
    assert!(air_gapped
        .hub_markdown
        .contains(&format!("```yaml\n{values}\n```")));
    Ok(())
}

/// How many things reach out by themselves is said in a sentence above the table that lists them,
/// on the page and in its Markdown.
#[tokio::test]
async fn the_air_gapped_page_counts_the_connections_it_lists() -> TestResult {
    let site = site()?;
    let on_its_own = home_catalog().air_gapped.hub["connections"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|connection| connection["onByDefault"] == true)
        .count();
    let count = ["No", "One", "Two", "Three", "Four", "Five", "Six", "Seven"]
        .get(on_its_own)
        .ok_or("a longer count")?;
    let sentence = format!("{count} things reach out on their own unless you change a setting.");
    let page = text(&site, "/enterprise/air-gapped").await?;
    let markdown = text(&site, "/enterprise/air-gapped.md").await?;
    assert!(page.contains(&sentence), "{sentence}");
    assert!(markdown.contains(&sentence), "{sentence}");
    assert_eq!(markdown.matches(" (on by default) | ").count(), on_its_own);
    Ok(())
}
