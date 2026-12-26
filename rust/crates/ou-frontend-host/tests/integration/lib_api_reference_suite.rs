//! The API reference (`api_reference.rs`), held to the Node APIReference
//! (`packages/App/FeatureSet/APIReference`) it ports.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::Response;
use axum::Router;
use flate2::read::GzDecoder;
use http_body_util::BodyExt;
use ou_frontend_host::api_reference::pascal_case_to_dashes;
use ou_frontend_host::api_reference::REFERENCE_DATA_TYPES;
use ou_frontend_host::api_reference::{
    generate_model_code_examples, ApiReferenceEngine, ReferenceCatalog, ReferenceColumnDoc,
    ReferenceResource, REFERENCE_SEARCH_INDEX_CACHE_CONTROL, REFERENCE_STATIC_CACHE_CONTROL,
};
use ou_schema_ir::{find_pg_table, pg_fields_required_on_create};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::convert::Infallible;
use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;
use tempfile::tempdir;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const ORIGIN: &str = "https://oneuptime.test";

/// Where the repository keeps the reference: its static files, and its words beside them.
fn reference_folder() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../packages/App/FeatureSet/APIReference")
}

pub(crate) fn static_root() -> Option<PathBuf> {
    Some(reference_folder().join("Static"))
}

fn reference(is_billing_enabled: bool) -> Arc<ApiReferenceEngine> {
    Arc::new(ApiReferenceEngine::new(
        format!("{ORIGIN}/"),
        is_billing_enabled,
        static_root(),
    ))
}

/// The words `group.key` of `lang`, as its file has them.
fn words(lang: &str, group: &str, key: &str) -> Result<String, Box<dyn std::error::Error>> {
    let file = reference_folder().join(format!("Locales/{lang}.json"));
    let locale: serde_json::Value = serde_json::from_slice(&std::fs::read(file)?)?;
    let found = locale["ui"].get(key).filter(|_| group == "ui");
    let found = found.or_else(|| locale["pages"][group].get(key));
    let found = found.and_then(serde_json::Value::as_str);
    Ok(found
        .ok_or(format!("{lang}: no {group}.{key}"))?
        .to_string())
}

/// `response` is the page that says there is none, in `lang`, written `dir`, and nobody keeps it.
async fn assert_is_not_found_page(response: Response, lang: &str, dir: &str) -> TestResult {
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        header_of(&response, "content-type"),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(header_of(&response, "etag"), None);
    assert_eq!(header_of(&response, "cache-control"), None);
    let page = text_of(response).await?;
    assert!(page.contains(&format!(r#"<html lang="{lang}" dir="{dir}""#)));
    let title = words(lang, "ui", "pageNotFoundTitle")?;
    assert!(page.contains(&title), "{lang}: {title}");
    assert!(!page.contains("rel=\"canonical\"") && !page.contains("og:url"));
    // The way on: the introduction, and every other page in the navigation.
    assert!(page.contains(&format!("href=\"/reference/{lang}/introduction\"")));
    assert!(page.contains(&format!("href=\"/reference/{lang}/monitor\"")));
    Ok(())
}

fn get(uri: &str, headers: &[(&str, &str)]) -> Result<Request<Body>, axum::http::Error> {
    headers
        .iter()
        .fold(Request::builder().uri(uri), |builder, (name, value)| {
            builder.header(*name, *value)
        })
        .body(Body::empty())
}

async fn answer(app: &Router, request: Request<Body>) -> Result<Response, Infallible> {
    app.clone().oneshot(request).await
}

fn header_of<'a>(response: &'a Response, name: &str) -> Option<&'a str> {
    response.headers().get(name).and_then(|v| v.to_str().ok())
}

async fn bytes_of(response: Response) -> Result<Vec<u8>, axum::Error> {
    Ok(response.into_body().collect().await?.to_bytes().to_vec())
}

async fn text_of(response: Response) -> Result<String, Box<dyn std::error::Error>> {
    Ok(String::from_utf8(bytes_of(response).await?)?)
}

fn column(name: &str, column_type: &str, secret: bool) -> ReferenceColumnDoc {
    ReferenceColumnDoc {
        name: name.to_string(),
        column_type: column_type.to_string(),
        required: false,
        nullable: true,
        secret,
    }
}

fn widget(columns: Vec<ReferenceColumnDoc>) -> ReferenceResource {
    ReferenceResource {
        table_name: "Widget".to_string(),
        name: "Widget".to_string(),
        plural_name: "Widgets".to_string(),
        path: "widget".to_string(),
        crud_api_path: "/widget".to_string(),
        is_analytics: false,
        is_featured: false,
        description: String::new(),
        columns,
    }
}

#[test]
fn the_engine_says_what_it_documents() {
    let engine = reference(true);
    assert_eq!(
        format!("{engine:?}"),
        format!(
            "ApiReferenceEngine {{ public_origin: \"{ORIGIN}\", is_billing_enabled: true, resource_count: {} }}",
            engine.catalog.resources.len()
        )
    );
}

/// Resources.ts: every documented model, but no master-admin API on the billing-enabled build;
/// a model at the dashed form of its table, an analytics model at its CRUD route.
#[tokio::test]
async fn models_are_documented_where_resources_ts_documents_them() -> TestResult {
    let self_hosted = ReferenceCatalog::from_schema_ir(false);
    let cloud = ReferenceCatalog::from_schema_ir(true);
    for table in [
        "Project",
        "User",
        "UserTotpAuth",
        "UserTwoFactorBackupCode",
        "UserWebAuthn",
    ] {
        assert!(self_hosted.resources.iter().any(|r| r.table_name == table));
        assert!(!cloud.resources.iter().any(|r| r.table_name == table));
    }
    assert_eq!(self_hosted.resources.len(), cloud.resources.len() + 5);

    let monitor = cloud.find_resource("monitor").ok_or("no monitor")?;
    assert_eq!(
        (
            monitor.table_name.as_str(),
            monitor.name.as_str(),
            monitor.crud_api_path.as_str(),
            monitor.is_analytics,
            monitor.is_featured,
        ),
        ("Monitor", "Monitor", "/monitor", false, true)
    );
    let logs = cloud.find_resource("logs").ok_or("no logs")?;
    assert_eq!(
        (
            logs.table_name.as_str(),
            logs.name.as_str(),
            logs.plural_name.as_str(),
            logs.crud_api_path.as_str(),
            logs.is_analytics,
            logs.is_featured,
        ),
        ("LogItemV3", "Log", "Logs", "/logs", true, false)
    );
    assert!(!logs.columns.is_empty());
    assert!(logs
        .columns
        .iter()
        .all(|c| c.nullable == !c.required && !c.secret));
    assert!(cloud.find_resource("log-item-v3").is_none());

    let engine = reference(true);
    let log_page = engine
        .render_page_html("en", "logs", None)
        .await
        .ok_or("no logs page")?;
    assert!(log_page.contains(
        "<h1>Log</h1>\n<p>ClickHouse Analytics resource `LogItemV3` served at `/api/logs`.</p>"
    ));
    let monitor_page = engine
        .render_page_html("en", "monitor", None)
        .await
        .ok_or("no monitor page")?;
    assert!(monitor_page.contains(
        "<h1>Monitor</h1>\n<p>Database resource `Monitor` served at `/api/monitor`.</p>"
    ));
    Ok(())
}

/// A page is drawn once for its language and address and kept; a page the reference does not
/// have is drawn for no one.
#[tokio::test]
async fn a_page_is_drawn_once_and_kept() -> TestResult {
    let engine = reference(true);
    let first = engine
        .render_page_html("de", "pagination", None)
        .await
        .ok_or("no page")?;
    assert!(first.contains("<html lang=\"de\" dir=\"ltr\""));
    let title = words("de", "pagination", "metaTitle")?;
    assert!(first.contains(&title), "{title}");
    assert!(first.contains(&format!(
        "<link rel=\"canonical\" href=\"{ORIGIN}/reference/de/pagination\">"
    )));
    assert_eq!(
        engine.render_page_html("de", "pagination", None).await,
        Some(first)
    );
    assert_eq!(
        engine.render_page_html("en", "no-such-page", None).await,
        None
    );
    assert_eq!(
        engine
            .render_page_html("en", "master-admin-apis", None)
            .await,
        None
    );
    let self_hosted = reference(false);
    let master = self_hosted
        .render_page_html("fa", "master-admin-apis", None)
        .await
        .ok_or("no master admin page")?;
    assert!(master.contains("<html lang=\"fa\" dir=\"rtl\""));
    assert!(master.contains(&words("fa", "masterAdminApis", "title")?));
    assert!(master.contains("/api/admin/health/support-bundle"));
    Ok(())
}

/// A page is sent gzipped to a browser that takes that, and not again to one that has it.
#[tokio::test]
async fn a_page_is_sent_gzipped_and_not_again_to_who_has_it() -> TestResult {
    let app = reference(true).into_router();
    let ask = |headers: Vec<(&'static str, String)>| {
        let headers: Vec<(&str, &str)> = headers.iter().map(|(n, v)| (*n, v.as_str())).collect();
        get("/reference/de/errors", &headers)
    };
    let plain = answer(&app, ask(Vec::new())?).await?;
    assert_eq!(plain.status(), StatusCode::OK);
    assert_eq!(header_of(&plain, "content-encoding"), None);
    assert_eq!(header_of(&plain, "vary"), Some("Accept-Encoding"));
    assert_eq!(
        header_of(&plain, "cache-control"),
        Some("public, max-age=300, stale-while-revalidate=86400")
    );
    let etag = header_of(&plain, "etag").ok_or("no ETag")?.to_string();
    let page = bytes_of(plain).await?;

    let gzip = || ("accept-encoding", "gzip, br".to_string());
    let gzipped = answer(&app, ask(vec![gzip()])?).await?;
    assert_eq!(header_of(&gzipped, "content-encoding"), Some("gzip"));
    let gzipped_etag = header_of(&gzipped, "etag").ok_or("no ETag")?.to_string();
    assert_ne!(etag, gzipped_etag);
    let mut unzipped = Vec::new();
    GzDecoder::new(bytes_of(gzipped).await?.as_slice()).read_to_end(&mut unzipped)?;
    assert_eq!(unzipped, page);

    for headers in [
        vec![("if-none-match", etag)],
        vec![("if-none-match", gzipped_etag), gzip()],
    ] {
        let again = answer(&app, ask(headers)?).await?;
        assert_eq!(again.status(), StatusCode::NOT_MODIFIED);
        assert!(bytes_of(again).await?.is_empty());
    }
    Ok(())
}

/// The pages link the stylesheet the build wrote, under a name of its own that a browser keeps
/// for good; under another build's name it is sent and not kept.
#[tokio::test]
async fn the_pages_link_the_stylesheet_of_their_build() -> TestResult {
    let build = tempdir()?;
    std::fs::write(build.path().join("tailwind.aaaaaaaaaaaa.css"), "a{}")?;
    let engine = ApiReferenceEngine::new(ORIGIN, true, static_root());
    let app = Arc::new(engine.with_tailwind_directory(build.path())).into_router();
    let page = answer(&app, get("/reference/en/errors", &[])?).await?;
    let address = "/reference/tailwind/tailwind.aaaaaaaaaaaa.css";
    assert!(text_of(page)
        .await?
        .contains(&format!("href=\"{address}\"")));
    for (uri, cache_control) in [
        (address, "public, max-age=31536000, immutable"),
        ("/reference/tailwind/tailwind.bbbbbbbbbbbb.css", "no-store"),
    ] {
        let sheet = answer(&app, get(uri, &[])?).await?;
        assert_eq!(sheet.status(), StatusCode::OK, "{uri}");
        assert_eq!(header_of(&sheet, "cache-control"), Some(cache_control));
        assert_eq!(text_of(sheet).await?, "a{}");
    }
    let other = answer(&app, get("/reference/tailwind/style.css", &[])?).await?;
    assert_eq!(other.status(), StatusCode::NOT_FOUND);
    Ok(())
}

/// A link in a page's running text (a paragraph, a list, a table) is underlined, not told
/// apart by its colour alone: the accent on the text's colour is under the 3:1 that a link with
/// no other mark needs (WCAG 1.4.1, Lighthouse's `link-in-text-block`).
#[tokio::test]
async fn links_in_running_text_are_underlined() -> TestResult {
    let page = |page: &'static str| async move {
        let html = reference(false).render_page_html("en", page, None).await;
        html.ok_or_else(|| format!("{page} is a page"))
    };
    let openapi = page("openapi").await?;
    assert!(openapi.contains(r#"Open <a href="https://editor.swagger.io""#));
    let rule = ".prose :where(p, td, bdi, .list-decimal li, .list-disc li) :where(a) {";
    let declarations = openapi.split_once(rule).ok_or("no rule")?.1;
    let declarations = declarations.split_once('}').ok_or("no rule")?.0;
    assert!(declarations.contains("text-decoration: underline;"));
    // A resource's page.
    assert!(page("monitor").await?.contains(
        ".ref-main p a,.ref-main li a,.ref-main td a{text-decoration:underline;text-underline-offset:2px}"
    ));
    Ok(())
}

/// The code examples are drawn from a model's first six columns that are not secret: each a
/// value of its type, and the columns the server sets left out of what is created.
#[test]
fn code_examples_are_drawn_from_a_models_columns() -> TestResult {
    let examples = generate_model_code_examples(
        &widget(vec![
            column("secretKey", "Very Long Text", true),
            column("_id", "ObjectID", false),
            column("isEnabled", "Boolean", false),
            column("retryCount", "Small Number", false),
            column("createdAt", "Date", false),
            column("contactEmail", "Email", false),
            column("homepage", "URL", false),
            column("seventh", "Short Text", false),
        ]),
        "https://oneuptime.test/",
    );
    let endpoint = "https://oneuptime.test/api/widget";
    assert_eq!(examples.endpoint_url, endpoint);
    let list: serde_json::Value = serde_json::from_str(&examples.list_request_json)?;
    assert_eq!(
        list,
        json!({
            "query": {},
            "select": {
                "_id": true, "isEnabled": true, "retryCount": true, "createdAt": true,
                "contactEmail": true, "homepage": true
            },
            "limit": 10,
            "skip": 0
        })
    );
    assert_eq!(examples.list_request_json, format!("{list:#}"));
    let create: serde_json::Value = serde_json::from_str(&examples.create_request_json)?;
    assert_eq!(
        create,
        json!({ "data": {
            "isEnabled": true, "retryCount": 1, "contactEmail": "ops@example.com",
            "homepage": "https://example.com"
        }})
    );
    let response: serde_json::Value = serde_json::from_str(&examples.response_json)?;
    assert_eq!(
        response,
        json!({ "data": [{
            "_id": "01900000-0000-7000-8000-000000000001", "isEnabled": true, "retryCount": 1,
            "createdAt": "2026-01-01T00:00:00.000Z", "contactEmail": "ops@example.com",
            "homepage": "https://example.com"
        }], "count": 1 })
    );
    assert_eq!(
        examples.curl_list,
        format!(
            "curl -X POST \"{endpoint}/get-list\" \\\n  -H \"Content-Type: application/json\" \\\n  -H \"APIKey: YOUR_API_KEY\" \\\n  -d '{}'",
            examples.list_request_json
        )
    );
    assert_eq!(
        examples.curl_create,
        format!(
            "curl -X POST \"{endpoint}\" \\\n  -H \"Content-Type: application/json\" \\\n  -H \"APIKey: YOUR_API_KEY\" \\\n  -d '{}'",
            examples.create_request_json
        )
    );
    assert_eq!(
        examples.js_list,
        format!(
            "const response = await fetch(\"{endpoint}/get-list\", {{\n  method: \"POST\",\n  headers: {{ \"Content-Type\": \"application/json\", \"APIKey\": \"YOUR_API_KEY\" }},\n  body: JSON.stringify({}),\n}});\nconst data = await response.json();",
            examples.list_request_json
        )
    );
    assert_eq!(
        examples.js_create,
        format!(
            "const response = await fetch(\"{endpoint}\", {{\n  method: \"POST\",\n  headers: {{ \"Content-Type\": \"application/json\", \"APIKey\": \"YOUR_API_KEY\" }},\n  body: JSON.stringify({}),\n}});\nconst data = await response.json();",
            examples.create_request_json
        )
    );

    // Without an _id among them, the list still selects it.
    let others = generate_model_code_examples(
        &widget(vec![
            column("brandColor", "Color", false),
            column("settings", "JSON", false),
            column("tags", "Entity Array", false),
            column("title", "Short Text", false),
            column("version", "Version", false),
            column("deletedAt", "Date", false),
        ]),
        ORIGIN,
    );
    let list: serde_json::Value = serde_json::from_str(&others.list_request_json)?;
    assert_eq!(
        list["select"],
        json!({
            "_id": true, "brandColor": true, "settings": true, "tags": true, "title": true,
            "version": true, "deletedAt": true
        })
    );
    let create: serde_json::Value = serde_json::from_str(&others.create_request_json)?;
    assert_eq!(
        create,
        json!({ "data": {
            "brandColor": "#2563eb", "settings": {}, "tags": [], "title": "Example title"
        }})
    );
    let response: serde_json::Value = serde_json::from_str(&others.response_json)?;
    assert_eq!(
        response["data"][0],
        json!({
            "brandColor": "#2563eb", "settings": {}, "tags": [], "title": "Example title",
            "version": "Example version", "deletedAt": "2026-01-01T00:00:00.000Z"
        })
    );
    Ok(())
}

/// RenderContext.ts's search index payload: built once per language, kept raw and gzipped, its
/// ETag the digest of the raw bytes (`-gzip` after it for the gzipped ones).
#[tokio::test]
async fn the_search_index_is_built_once_raw_and_gzipped() -> TestResult {
    let engine = reference(true);
    let payload = engine.get_search_index_payload("en");
    assert!(Arc::ptr_eq(
        &payload,
        &engine.get_search_index_payload("en")
    ));
    assert!(!Arc::ptr_eq(
        &payload,
        &engine.get_search_index_payload("de")
    ));
    let hash = hex::encode(Sha256::digest(payload.body()));
    assert_eq!(payload.etag(false), format!("\"{hash}\""));
    assert_eq!(payload.etag(true), format!("\"{hash}-gzip\""));

    let app = engine.into_router();
    let raw = answer(&app, get("/reference/search-index/en.json", &[])?).await?;
    assert_eq!(raw.status(), StatusCode::OK);
    assert_eq!(
        header_of(&raw, "content-type"),
        Some("application/json; charset=utf-8")
    );
    assert_eq!(header_of(&raw, "content-encoding"), None);
    assert_eq!(header_of(&raw, "vary"), Some("Accept-Encoding"));
    assert_eq!(header_of(&raw, "etag"), Some(payload.etag(false).as_str()));
    assert_eq!(
        header_of(&raw, "cache-control"),
        Some(REFERENCE_SEARCH_INDEX_CACHE_CONTROL)
    );
    assert_eq!(bytes_of(raw).await?, payload.body());

    let gzipped = answer(
        &app,
        get(
            "/reference/search-index/en.json",
            &[("accept-encoding", "br, gzip")],
        )?,
    )
    .await?;
    assert_eq!(gzipped.status(), StatusCode::OK);
    assert_eq!(header_of(&gzipped, "content-encoding"), Some("gzip"));
    assert_eq!(
        header_of(&gzipped, "etag"),
        Some(payload.etag(true).as_str())
    );
    let mut unzipped = Vec::new();
    GzDecoder::new(bytes_of(gzipped).await?.as_slice()).read_to_end(&mut unzipped)?;
    assert_eq!(unzipped, payload.body());

    let unsupported = answer(&app, get("/reference/search-index/xx.json", &[])?).await?;
    assert_eq!(unsupported.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        header_of(&unsupported, "content-type"),
        Some("application/json; charset=utf-8")
    );
    assert_eq!(
        text_of(unsupported).await?,
        r#"{"error":"Unsupported language"}"#
    );
    Ok(())
}

/// Index.ts's routes: a language alone goes to its introduction, a page alone to its English
/// address, both with the query they came with; anything else is the 404 page, in the address's
/// language where it names one.
#[tokio::test]
async fn the_reference_answers_its_addresses_as_index_ts() -> TestResult {
    let app = reference(true).into_router();
    for (uri, location) in [
        ("/reference/fr", "/reference/fr/introduction"),
        ("/reference/fr?", "/reference/fr/introduction"),
        (
            "/reference/zh-TW?a=1&b=%20",
            "/reference/zh-TW/introduction?a=1&b=%20",
        ),
        (
            "/reference/permissions?x=1",
            "/reference/en/permissions?x=1",
        ),
        ("/reference/status", "/reference/en/status"),
        ("/reference/monitor", "/reference/en/monitor"),
    ] {
        let response = answer(&app, get(uri, &[])?).await?;
        assert_eq!(response.status(), StatusCode::MOVED_PERMANENTLY, "{uri}");
        assert_eq!(header_of(&response, "location"), Some(location), "{uri}");
    }
    for (uri, lang, dir) in [
        ("/reference/no-such-page", "en", "ltr"),
        ("/reference/master-admin-apis", "en", "ltr"),
        ("/reference/xx/introduction", "en", "ltr"),
        ("/reference/fa/no-such-page", "fa", "rtl"),
        ("/reference/fa/page-not-found", "fa", "rtl"),
        ("/reference/de/master-admin-apis", "de", "ltr"),
        ("/reference/en/introduction/more", "en", "ltr"),
        ("/reference/de/introduction/more", "de", "ltr"),
        ("/reference/xx/introduction/more", "en", "ltr"),
    ] {
        let response = answer(&app, get(uri, &[])?).await?;
        assert_is_not_found_page(response, lang, dir)
            .await
            .map_err(|error| format!("{uri}: {error}"))?;
    }
    let page = answer(&app, get("/reference/ja/errors", &[])?).await?;
    assert_eq!(page.status(), StatusCode::OK);
    assert_eq!(
        header_of(&page, "content-type"),
        Some("text/html; charset=utf-8")
    );
    assert!(text_of(page)
        .await?
        .contains(&words("ja", "errors", "title")?));

    let self_hosted = reference(false).into_router();
    let master = answer(&self_hosted, get("/reference/master-admin-apis", &[])?).await?;
    assert_eq!(master.status(), StatusCode::MOVED_PERMANENTLY);
    assert_eq!(
        header_of(&master, "location"),
        Some("/reference/en/master-admin-apis")
    );
    Ok(())
}

/// `/reference/static/*`: a file under the static root, kept 30 days; nothing outside it, no
/// dotfile, and nothing at all without a root.
#[tokio::test]
async fn static_files_are_read_only_under_their_root() -> TestResult {
    let none = Arc::new(ApiReferenceEngine::new(ORIGIN, true, None)).into_router();
    let missing_root = answer(&none, get("/reference/static/ref.css", &[])?).await?;
    assert_eq!(missing_root.status(), StatusCode::NOT_FOUND);

    let root = tempdir()?;
    std::fs::write(root.path().join("ref.css"), "body{}")?;
    std::fs::create_dir_all(root.path().join("fonts"))?;
    std::fs::write(root.path().join("fonts/mono.woff2"), b"wOF2")?;
    std::fs::write(root.path().join(".env"), "SECRET=1")?;
    let app = Arc::new(ApiReferenceEngine::new(
        ORIGIN,
        true,
        Some(root.path().to_path_buf()),
    ))
    .into_router();
    let css = answer(&app, get("/reference/static/ref.css", &[])?).await?;
    assert_eq!(css.status(), StatusCode::OK);
    assert_eq!(
        header_of(&css, "content-type"),
        Some("text/css; charset=utf-8")
    );
    assert_eq!(
        header_of(&css, "cache-control"),
        Some(REFERENCE_STATIC_CACHE_CONTROL)
    );
    assert_eq!(text_of(css).await?, "body{}");
    let font = answer(&app, get("/reference/static/fonts/mono.woff2", &[])?).await?;
    assert_eq!(font.status(), StatusCode::OK);
    assert_eq!(bytes_of(font).await?, b"wOF2".to_vec());
    for uri in [
        "/reference/static/.env",
        "/reference/static/fonts/../.env",
        "/reference/static/nope.css",
        "/reference/static/fonts",
        "/reference/static//etc/hostname",
    ] {
        let response = answer(&app, get(uri, &[])?).await?;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
        assert!(bytes_of(response).await?.is_empty(), "{uri}");
    }
    Ok(())
}

/// Issue #16187 (2/4): `/reference/static/*`, `/reference/assets/*`, `/reference/fonts/*`,
/// and `/reference/favicon.ico` negotiate precompressed `.br`/`.gz` siblings (and on-the-fly
/// gzip fallback), emit encoding-distinct strong `ETag` + `Last-Modified`, honor conditional
/// `304`, and serve byte `Range` requests (`206` / `416`).
#[tokio::test]
async fn reference_static_assets_serve_precompressed_etags_304_and_ranges() -> TestResult {
    let root = tempdir()?;
    std::fs::write(root.path().join("ref.css"), "body { color: #000; }")?;
    std::fs::write(root.path().join("ref.css.gz"), b"ref-gz-bytes")?;
    std::fs::write(root.path().join("ref.css.br"), b"ref-br-bytes")?;
    std::fs::create_dir_all(root.path().join("assets"))?;
    let big_js = "console.log('reference-bundle');\n".repeat(40);
    std::fs::write(root.path().join("assets/app.js"), &big_js)?;
    std::fs::create_dir_all(root.path().join("fonts"))?;
    std::fs::write(root.path().join("fonts/mono.woff2"), b"wOF2FONT")?;
    std::fs::write(root.path().join("favicon.ico"), b"ICO12345")?;

    let app = Arc::new(ApiReferenceEngine::new(
        ORIGIN,
        true,
        Some(root.path().to_path_buf()),
    ))
    .into_router();

    // Brotli preferred over gzip on equal weights; distinct strong ETag with `-br`.
    let br = answer(
        &app,
        get(
            "/reference/static/ref.css",
            &[("accept-encoding", "gzip, br")],
        )?,
    )
    .await?;
    assert_eq!(br.status(), StatusCode::OK);
    assert_eq!(header_of(&br, "content-encoding"), Some("br"));
    assert_eq!(header_of(&br, "vary"), Some("Accept-Encoding"));
    let br_etag = header_of(&br, "etag").ok_or("missing br etag")?.to_string();
    assert!(br_etag.ends_with("-br\""), "{br_etag}");
    assert!(
        header_of(&br, "last-modified").is_some_and(|lm| lm.ends_with(" GMT")),
        "missing GMT Last-Modified"
    );
    assert_eq!(bytes_of(br).await?, b"ref-br-bytes".to_vec());

    // RFC 9110 q=0 refusal for br selects gzip with distinct `-gzip` ETag.
    let gz = answer(
        &app,
        get(
            "/reference/static/ref.css",
            &[("accept-encoding", "br;q=0, gzip")],
        )?,
    )
    .await?;
    assert_eq!(gz.status(), StatusCode::OK);
    assert_eq!(header_of(&gz, "content-encoding"), Some("gzip"));
    let gz_etag = header_of(&gz, "etag").ok_or("missing gz etag")?.to_string();
    assert!(gz_etag.ends_with("-gzip\""), "{gz_etag}");
    assert_ne!(br_etag, gz_etag);
    assert_eq!(bytes_of(gz).await?, b"ref-gz-bytes".to_vec());

    // Matching ETag returns 304; cross-encoding ETag returns 200.
    let not_mod = answer(
        &app,
        get(
            "/reference/static/ref.css",
            &[
                ("accept-encoding", "br;q=0, gzip"),
                ("if-none-match", &gz_etag),
            ],
        )?,
    )
    .await?;
    assert_eq!(not_mod.status(), StatusCode::NOT_MODIFIED);
    assert!(bytes_of(not_mod).await?.is_empty());

    let wrong_enc_etag = answer(
        &app,
        get(
            "/reference/static/ref.css",
            &[
                ("accept-encoding", "br;q=0, gzip"),
                ("if-none-match", &br_etag),
            ],
        )?,
    )
    .await?;
    assert_eq!(wrong_enc_etag.status(), StatusCode::OK);

    // Refusing both encodings serves identity bytes with raw ETag.
    let raw = answer(
        &app,
        get(
            "/reference/static/ref.css",
            &[("accept-encoding", "br;q=0, gzip;q=0")],
        )?,
    )
    .await?;
    assert_eq!(raw.status(), StatusCode::OK);
    assert_eq!(header_of(&raw, "content-encoding"), None);
    let raw_etag = header_of(&raw, "etag")
        .ok_or("missing raw etag")?
        .to_string();
    assert_ne!(raw_etag, gz_etag);
    assert_eq!(text_of(raw).await?, "body { color: #000; }");

    // `/reference/assets/*` performs on-the-fly gzip fallback for bodies >= 1000 bytes.
    let js = answer(
        &app,
        get("/reference/assets/app.js", &[("accept-encoding", "gzip")])?,
    )
    .await?;
    assert_eq!(js.status(), StatusCode::OK);
    assert_eq!(header_of(&js, "content-encoding"), Some("gzip"));
    assert_eq!(header_of(&js, "vary"), Some("Accept-Encoding"));
    let mut gunzipped = String::new();
    GzDecoder::new(bytes_of(js).await?.as_slice()).read_to_string(&mut gunzipped)?;
    assert_eq!(gunzipped, big_js);

    // `/reference/fonts/*` and `/reference/favicon.ico` support Range requests + ETag.
    let font_range = answer(
        &app,
        get("/reference/fonts/mono.woff2", &[("range", "bytes=0-3")])?,
    )
    .await?;
    assert_eq!(font_range.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(header_of(&font_range, "content-range"), Some("bytes 0-3/8"));
    assert_eq!(bytes_of(font_range).await?, b"wOF2".to_vec());

    let fav = answer(
        &app,
        get("/reference/favicon.ico", &[("range", "bytes=3-7")])?,
    )
    .await?;
    assert_eq!(fav.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(header_of(&fav, "content-range"), Some("bytes 3-7/8"));
    assert_eq!(bytes_of(fav).await?, b"12345".to_vec());
    Ok(())
}

/// A resource's page shows the code examples drawn for it. The template read them by names the
/// examples are not serialized with, so every block of every resource page was empty.
#[tokio::test]
async fn a_resource_page_shows_its_code_examples() -> TestResult {
    let engine = reference(true);
    let monitor = engine
        .catalog
        .find_resource("monitor")
        .ok_or("no monitor")?;
    let examples = generate_model_code_examples(monitor, ORIGIN);
    let page = engine
        .render_page_html("en", "monitor", None)
        .await
        .ok_or("no page")?;
    for shown in [
        format!("data-endpoint=\"{ORIGIN}/api/monitor\""),
        format!("<pre class=\"code-curl\">{}</pre>", examples.curl_list),
        format!("<pre class=\"code-js\">{}</pre>", examples.js_list),
        format!("<pre class=\"code-curl\">{}</pre>", examples.curl_create),
        format!("<pre class=\"code-js\">{}</pre>", examples.js_create),
        format!("<pre class=\"code-json\">{}</pre>", examples.response_json),
    ] {
        assert!(page.contains(&shown), "{shown}");
    }
    Ok(())
}

/// Index.ts's pickLanguage: the first language of Accept-Language whose primary subtag is one
/// the reference has, whatever its weight (Chinese never: its pages are zh-CN and zh-TW), and
/// English without one. Node reads a repeated header as one, joined with ", ".
#[tokio::test]
async fn the_reference_picks_a_language_as_pick_language_does() -> TestResult {
    let app = reference(true).into_router();
    for (accept, lang) in [
        (&[][..], "en"),
        (&[""][..], "en"),
        (&["de-DE,de;q=0.9"][..], "de"),
        (&["zh-CN,zh;q=0.9,en;q=0.8"][..], "en"),
        (&["zh-TW, fa"][..], "fa"),
        (&["fr;q=0.1, de;q=0.9"][..], "fr"),
        (&["nb-NO, da"][..], "da"),
        (&["ES"][..], "es"),
        (&[" , ;q=1, ja"][..], "ja"),
        (&["xx", "hi-IN"][..], "hi"),
    ] {
        let headers: Vec<(&str, &str)> = accept
            .iter()
            .map(|value| ("accept-language", *value))
            .collect();
        let root = answer(&app, get("/reference", &headers)?).await?;
        assert_eq!(root.status(), StatusCode::FOUND, "{accept:?}");
        assert_eq!(
            header_of(&root, "location"),
            Some(format!("/reference/{lang}/introduction").as_str()),
            "{accept:?}"
        );
        assert!(header_of(&root, "vary")
            .is_some_and(|vary| vary.split(',').any(|name| name.trim() == "Accept-Language")));
        let legacy = answer(&app, get("/reference/page-not-found", &headers)?).await?;
        assert_eq!(legacy.status(), StatusCode::FOUND, "{accept:?}");
        assert_eq!(
            header_of(&legacy, "location"),
            Some(format!("/reference/{lang}/page-not-found").as_str()),
            "{accept:?}"
        );
    }
    Ok(())
}

/// Index.ts's `/reference/search-index/:lang.json` takes a name of one character or more before
/// ".json"; any other name there is no route of the reference's but its catch-all, the 404
/// page in English.
#[tokio::test]
async fn a_search_index_address_without_a_language_file_is_the_404_page() -> TestResult {
    let app = reference(true).into_router();
    for uri in [
        "/reference/search-index/en",
        "/reference/search-index/.json",
        "/reference/search-index/en.js",
    ] {
        let response = answer(&app, get(uri, &[])?).await?;
        assert_is_not_found_page(response, "en", "ltr")
            .await
            .map_err(|error| format!("{uri}: {error}"))?;
    }
    // A name with no language the reference has is the index's own refusal.
    let unsupported = answer(&app, get("/reference/search-index/en.json.json", &[])?).await?;
    assert_eq!(unsupported.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        text_of(unsupported).await?,
        r#"{"error":"Unsupported language"}"#
    );
    Ok(())
}

/// The search index answers 304 when Express's `req.fresh` (the fresh package) finds the
/// client's copy current: a list of ETags split at commas and stripped of spaces alone, "*"
/// only as the whole header, never with `Cache-Control: no-cache`, and never with an
/// If-Modified-Since, there being no Last-Modified to compare it with. Node reads a repeated
/// If-None-Match or Cache-Control as one, joined with ", ".
#[tokio::test]
async fn the_search_index_is_not_modified_only_when_express_finds_it_fresh() -> TestResult {
    let engine = reference(true);
    let etag = engine.get_search_index_payload("en").etag(false);
    let app = engine.into_router();
    let weak = format!("W/{etag}");
    let listed = format!("\"other\", {etag}");
    let listed_tight = format!("\"other\",{etag}");
    let padded = format!("  {etag}  ");
    let tabbed = format!("\"other\",\t{etag}");
    let star_listed = "\"other\", *".to_string();
    let spaced_pair = format!("{etag} \"other\"");
    let since = "Thu, 01 Jan 2026 00:00:00 GMT";
    let cases: Vec<(Vec<(&str, &str)>, bool)> = vec![
        (vec![("if-none-match", &etag)], true),
        (vec![("if-none-match", &weak)], true),
        (vec![("if-none-match", &listed)], true),
        (vec![("if-none-match", &listed_tight)], true),
        (vec![("if-none-match", &padded)], true),
        (vec![("if-none-match", "*")], true),
        (
            vec![("if-none-match", "\"other\""), ("if-none-match", &etag)],
            true,
        ),
        (
            vec![("if-none-match", &etag), ("cache-control", "max-age=0")],
            true,
        ),
        (
            vec![("if-none-match", &etag), ("cache-control", "no-cache-x")],
            true,
        ),
        (vec![], false),
        (vec![("if-none-match", "")], false),
        (vec![("if-none-match", &tabbed)], false),
        (vec![("if-none-match", &star_listed)], false),
        (vec![("if-none-match", &spaced_pair)], false),
        (
            vec![("if-none-match", &etag), ("cache-control", "no-cache")],
            false,
        ),
        (
            vec![
                ("if-none-match", &etag),
                ("cache-control", "max-age=0,\tno-cache "),
            ],
            false,
        ),
        (
            vec![
                ("if-none-match", &etag),
                ("cache-control", "max-age=0"),
                ("cache-control", "no-cache"),
            ],
            false,
        ),
        (
            vec![("if-none-match", &etag), ("if-modified-since", since)],
            false,
        ),
        (vec![("if-modified-since", since)], false),
        (
            vec![("if-none-match", "*"), ("if-modified-since", since)],
            false,
        ),
    ];
    for (headers, fresh) in cases {
        let response = answer(&app, get("/reference/search-index/en.json", &headers)?).await?;
        if fresh {
            assert_eq!(response.status(), StatusCode::NOT_MODIFIED, "{headers:?}");
            assert_eq!(header_of(&response, "etag"), Some(etag.as_str()));
            assert_eq!(header_of(&response, "vary"), Some("Accept-Encoding"));
            assert_eq!(
                header_of(&response, "cache-control"),
                Some(REFERENCE_SEARCH_INDEX_CACHE_CONTROL)
            );
            assert!(bytes_of(response).await?.is_empty());
        } else {
            assert_eq!(response.status(), StatusCode::OK, "{headers:?}");
        }
    }
    Ok(())
}

/// The 52 data types, in the order of the navigation, each a page at its own path. Domain's is
/// domain-name, the Domain model's own page being domain; JSON is none of them.
#[tokio::test]
async fn data_types_are_data_types_ts_own() -> TestResult {
    let paths: Vec<&str> = REFERENCE_DATA_TYPES.iter().map(|d| d.path).collect();
    assert_eq!(
        paths,
        [
            "object-id",
            "decimal",
            "name",
            "equal-to",
            "equal-to-or-null",
            "monitor-steps",
            "monitor-step",
            "recurring",
            "restriction-times",
            "monitor-criteria",
            "positive-number",
            "monitor-criteria-instance",
            "not-equal",
            "email",
            "phone",
            "color",
            "domain-name",
            "version",
            "ip",
            "route",
            "url",
            "permission",
            "search",
            "greater-than",
            "greater-than-or-equal",
            "greater-than-or-null",
            "less-than-or-null",
            "less-than",
            "less-than-or-equal",
            "port",
            "hostname",
            "hashed-string",
            "date-time",
            "buffer",
            "in-between",
            "not-null",
            "is-null",
            "includes",
            "owned-by",
            "dashboard-component",
            "dashboard-view-config",
            "criteria-filter",
            "criteria-incident",
            "criteria-alert",
            "check-on",
            "filter-type",
            "filter-condition",
            "monitor-step-log-monitor",
            "monitor-step-trace-monitor",
            "monitor-step-metric-monitor",
            "monitor-step-dns-monitor",
            "monitor-step-snmp-monitor",
        ]
    );
    let of = |path: &str| REFERENCE_DATA_TYPES.iter().find(|d| d.path == path);
    let domain = of("domain-name").ok_or("no domain-name")?;
    assert_eq!(
        (domain.name, domain.description, domain.category),
        ("Domain", "A domain name type (e.g., example.com).", None)
    );
    let steps = of("monitor-steps").ok_or("no monitor-steps")?;
    assert_eq!(
        (steps.name, steps.description, steps.category),
        (
            "MonitorSteps",
            "Complex nested object describing monitor check configuration including steps and default status.",
            Some("Monitor")
        )
    );

    let engine = reference(true);
    let data_type = engine
        .render_page_html("en", "domain-name", None)
        .await
        .ok_or("no domain-name page")?;
    assert!(data_type.contains("A domain name type (e.g., example.com)."));
    assert!(!data_type.contains("/api/domain\""));
    let model = engine
        .render_page_html("en", "domain", None)
        .await
        .ok_or("no domain page")?;
    assert!(model
        .contains("<h1>Domain</h1>\n<p>Database resource `Domain` served at `/api/domain`.</p>"));
    assert_eq!(engine.render_page_html("en", "json", None).await, None);
    Ok(())
}

/// Text.pascalCaseToDashes, as Node gives it: a dash before every capital, a dash for every
/// space, one dash taken off each end, then lower case and JavaScript's trim.
#[test]
fn names_are_dashed_as_text_pascal_case_to_dashes_dashes_them() {
    for (word, dashed) in [
        ("Monitor", "monitor"),
        ("StatusPageDomain", "status-page-domain"),
        ("IncidentStateTimeline", "incident-state-timeline"),
        ("APIKey", "a-p-i-key"),
        ("OAuth2Client", "o-auth2-client"),
        ("Foo Bar", "foo--bar"),
        ("foo bar", "foo-bar"),
        ("A B", "a--b"),
        ("--x", "-x"),
        ("x--", "x-"),
        ("Monitor ", "monitor"),
        (" Monitor", "-monitor"),
        ("\u{c9}Cole", "\u{e9}-cole"),
        ("\u{c9}a", "\u{e9}a"),
        ("aB C", "a-b--c"),
        ("On-Call Duty", "on--call--duty"),
        ("already-dashed", "already-dashed"),
        ("", ""),
        ("-", ""),
        ("--", ""),
        ("\tTab", "-tab"),
        ("Big  Gap", "big---gap"),
    ] {
        assert_eq!(pascal_case_to_dashes(word), dashed, "{word:?}");
    }
}

/// Resources.ts's getFeaturedResources: the featured tables' resources in the order every
/// resource is listed in, by name.
#[tokio::test]
async fn featured_resources_are_listed_by_name() -> TestResult {
    let engine = reference(true);
    let featured: Vec<(&str, &str)> = engine
        .catalog
        .featured_resources()
        .into_iter()
        .map(|r| (r.name.as_str(), r.path.as_str()))
        .collect();
    assert_eq!(
        featured,
        [
            ("Incident", "incident"),
            ("Label", "label"),
            ("Maintenance Event", "scheduled-maintenance"),
            ("Monitor", "monitor"),
            ("On-Call Policy", "on-call-duty-policy"),
            ("Status Page", "status-page"),
            ("Team", "team"),
            ("Team Member", "team-member"),
        ]
    );
    let page = engine
        .render_page_html("de", "introduction", None)
        .await
        .ok_or("no page")?;
    let mut rest = page
        .split_once("id=\"resources\"")
        .ok_or("no featured resources")?
        .1;
    for (name, path) in &featured {
        let link = format!("href=\"/reference/de/{path}\"");
        rest = rest.split_once(&link).ok_or(format!("no {link}"))?.1;
        assert!(rest
            .split_once("</a>")
            .is_some_and(|(card, _)| card.contains(name)));
    }
    Ok(())
}

/// The `<loc>`s of a sitemap, in order.
fn locs_of(xml: &str) -> Vec<&str> {
    xml.split("<loc>")
        .skip(1)
        .filter_map(|rest| rest.split_once("</loc>").map(|(loc, _)| loc))
        .collect()
}

/// Sitemap.ts's sitemap (buildSitemapXml): one indented `<url>` a line for every page the
/// navigation lists once, in the order a reader meets them - the guides as Navigation.ts lists
/// them, the resources by ApiResourceCategories.ts's category and by name in each, then the
/// data types, the uncategorised first. The status page is a page, but none the navigation
/// lists.
#[tokio::test]
async fn the_sitemap_lists_the_navigation_as_sitemap_ts_does() -> TestResult {
    let engine = reference(true);
    let xml = engine.generate_sitemap_xml();
    assert!(xml.starts_with(&format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n  <url>\n    <loc>{ORIGIN}/reference/en/introduction</loc>\n  </url>\n  <url>\n"
    )));
    assert!(xml.ends_with("</loc>\n  </url>\n</urlset>\n"));
    let pages: Vec<String> = locs_of(&xml)
        .into_iter()
        .map(|loc| loc.replace(&format!("{ORIGIN}/reference/en/"), ""))
        .collect();
    let guides = [
        "introduction",
        "authentication",
        "pagination",
        "permissions",
        "data-types",
        "errors",
        "openapi",
    ];
    assert_eq!(pages[..7], guides);
    let resources = engine.catalog.resources.len();
    assert_eq!(pages.len(), 7 + resources + REFERENCE_DATA_TYPES.len());
    assert!(!pages.iter().any(|page| page == "status"));
    let at = |page: &str| pages.iter().position(|p| p == page);
    let by_category = [
        "label",
        "incident",
        "alert",
        "monitor",
        "on-call-duty-policy",
        "status-page",
        "logs",
        "api-key",
        "team",
    ];
    let positions: Vec<Option<usize>> = by_category.iter().map(|page| at(page)).collect();
    assert!(positions
        .iter()
        .all(|p| p.is_some_and(|i| (7..7 + resources).contains(&i))));
    assert!(
        positions.windows(2).all(|pair| pair[0] < pair[1]),
        "{positions:?}"
    );
    assert_eq!(pages[7 + resources], "object-id");
    assert_eq!(
        at("monitor-steps"),
        at("dashboard-view-config").map(|i| i + 1)
    );
    assert_eq!(
        pages.last().map(String::as_str),
        Some("monitor-step-snmp-monitor")
    );

    let self_hosted = reference(false).generate_sitemap_xml();
    assert_eq!(
        locs_of(&self_hosted)[7],
        format!("{ORIGIN}/reference/en/master-admin-apis")
    );

    // An address is XML text: all five of its special characters are escaped.
    let odd = ApiReferenceEngine::new("https://a.test/x&y'z\"<>", true, None);
    assert!(odd.generate_sitemap_xml().contains(
        "    <loc>https://a.test/x&amp;y&apos;z&quot;&lt;&gt;/reference/en/introduction</loc>\n"
    ));
    Ok(())
}

/// The self-hosted reference lists its Master Admin APIs guide in the search index too,
/// using Node's `{ lang, entries }` envelope consumed by `docs.js`.
#[test]
fn the_self_hosted_search_index_lists_the_master_admin_guide() -> TestResult {
    let cloud: serde_json::Value =
        serde_json::from_slice(&reference(true).get_search_index_payload("en").body())?;
    let self_hosted: serde_json::Value =
        serde_json::from_slice(&reference(false).get_search_index_payload("ko").body())?;
    assert_eq!(cloud["lang"], "en");
    assert_eq!(self_hosted["lang"], "ko");
    let entries =
        |index: &serde_json::Value| index["entries"].as_array().cloned().unwrap_or_default();
    let ko_entries = entries(&self_hosted);
    let en_entries = entries(&cloud);
    let name = words("ko", "ui", "masterAdminApisLink")?;
    let section = words("ko", "ui", "guides")?;
    assert!(ko_entries.iter().any(|entry| {
        entry["name"] == name.as_str()
            && entry["slug"] == "master-admin-apis"
            && entry["section"] == section.as_str()
            && entry["url"] == "/reference/ko/master-admin-apis"
    }));
    assert!(!en_entries
        .iter()
        .any(|entry| entry["slug"] == "master-admin-apis"));
    assert_eq!(ko_entries.len(), en_entries.len() + 6);
    Ok(())
}

#[tokio::test]
async fn monitor_reference_has_fields_permissions_valid_create_example_and_mounted_fonts_favicon(
) -> TestResult {
    let engine = reference(true);

    // 1. Monitor create example sends required valid columns (`name`, `monitorType`), NEVER
    //    server-owned or archive columns (`archivedAt`, `archivedByUserId`, `createdByActorId`).
    let monitor = engine
        .catalog
        .find_resource("monitor")
        .ok_or("no monitor")?;
    let ex = generate_model_code_examples(monitor, ORIGIN);
    let create_body: serde_json::Value = serde_json::from_str(&ex.create_request_json)?;
    let data = create_body["data"].as_object().ok_or("data object")?;
    assert!(
        data.contains_key("name"),
        "Monitor create example must include name"
    );
    assert!(
        data.contains_key("monitorType"),
        "Monitor create example must include monitorType"
    );
    for forbidden in [
        "archivedAt",
        "archivedByUserId",
        "createdByActorId",
        "createdByUserId",
        "_id",
    ] {
        assert!(
            !data.contains_key(forbidden),
            "Monitor create example must not include {forbidden}"
        );
    }

    // 2. Rendered Monitor page includes stylesheet, permissions table, model fields, endpoints.
    let html = engine
        .render_page_html("en", "monitor", None)
        .await
        .ok_or("monitor page")?;
    assert!(html.contains("<style>"), "page must include styles");
    assert!(
        html.contains("Model Fields"),
        "page must render fields section"
    );
    assert!(
        html.contains("Permissions"),
        "page must render permissions section"
    );
    assert!(html.contains("<code>monitorType</code>"));
    assert!(html.contains("/api/monitor/count-by-group"));
    assert!(html.contains("PUT</span> <code>https://oneuptime.test/api/monitor/{id}</code>"));
    assert!(html.contains("DELETE</span> <code>https://oneuptime.test/api/monitor/{id}</code>"));

    // 3. Static guides have real developer content (not a one-sentence stub).
    for (slug, must_contain) in [
        ("introduction", "Featured Resources"),
        ("authentication", "ApiKey"),
        ("pagination", "10,000"),
        ("errors", "422"),
        ("permissions", "CreateProjectMonitor"),
        ("openapi", "/api/openapi/spec?group="),
        ("data-types", "MonitorSteps"),
    ] {
        let guide_html = engine
            .render_page_html("en", slug, None)
            .await
            .ok_or_else(|| format!("missing guide {slug}"))?;
        assert!(
            guide_html.contains(must_contain),
            "guide {slug} missing `{must_contain}`"
        );
    }

    // 4. Search index matches `docs.js:1092` contract (`payload.entries` with `name`, `slug`, `apiPath`).
    let idx: serde_json::Value =
        serde_json::from_slice(&engine.get_search_index_payload("en").body())?;
    let monitor_entry = idx["entries"]
        .as_array()
        .ok_or("entries array")?
        .iter()
        .find(|e| e["slug"] == "monitor")
        .ok_or("monitor search entry")?;
    assert_eq!(monitor_entry["name"], "Monitor");
    assert_eq!(monitor_entry["apiPath"], "/api/monitor");

    // 5. `/reference/fonts/*` and `/reference/favicon.ico` are the static root's files.
    let app = Arc::clone(&engine).into_router();
    let fav = answer(&app, get("/reference/favicon.ico", &[])?).await?;
    assert_eq!(fav.status(), StatusCode::OK);
    let font = answer(
        &app,
        get("/reference/fonts/JetBrainsMono-Regular.woff2", &[])?,
    )
    .await?;
    assert_eq!(font.status(), StatusCode::OK);

    Ok(())
}

/// Extracts the sorted set of field names that carry the `Required` pill badge inside the rendered
/// `<section id="fields">` table of an API reference HTML page.
fn extract_required_badges_from_html(html: &str) -> Result<BTreeSet<String>, String> {
    let fields_start = html
        .find("<section id=\"fields\">")
        .ok_or_else(|| "missing <section id=\"fields\">".to_string())?;
    let fields_html = &html[fields_start..];
    let fields_end = fields_html
        .find("</section>")
        .ok_or_else(|| "missing </section> for fields".to_string())?;
    let table_html = &fields_html[..fields_end];

    let mut badged = BTreeSet::new();
    for row in table_html.split("<tr>\n<td><code>").skip(1) {
        let Some(name_end) = row.find("</code>") else {
            continue;
        };
        let field_name = &row[..name_end];
        let first_cell_end = row.find("</td>").unwrap_or(row.len());
        let first_cell = &row[..first_cell_end];
        if first_cell.contains("<span class=\"ref-pill ref-pill--req\">Required</span>") {
            badged.insert(field_name.to_string());
        }
    }
    Ok(badged)
}

/// Every documented API reference page badges a field `Required` — and includes it in its create
/// example — strictly by Node's `ModelSchema` / `pg_fields_required_on_create` rule (#14646).
#[tokio::test]
async fn api_reference_required_badges_and_create_examples_match_create_schema_on_every_model(
) -> TestResult {
    let engine = reference(false);

    // 1. Targeted regressions from #14646 and Node's RequiredOnCreateBadges.test.ts.
    let detection_html = engine
        .render_page_html("en", "detection-rule", None)
        .await
        .ok_or("detection-rule page")?;
    let detection_badges = extract_required_badges_from_html(&detection_html)?;
    assert!(detection_badges.contains("name"));
    assert!(!detection_badges.contains("isEnabled"));

    let monitor_html = engine
        .render_page_html("en", "monitor", None)
        .await
        .ok_or("monitor page")?;
    let monitor_badges = extract_required_badges_from_html(&monitor_html)?;
    assert!(monitor_badges.contains("name"));
    assert!(monitor_badges.contains("monitorType"));
    for omitted in [
        "_id",
        "projectId",
        "slug",
        "isArchived",
        "disableActiveMonitoring",
        "currentMonitorStatusId",
    ] {
        assert!(
            !monitor_badges.contains(omitted),
            "Monitor API reference must not badge {omitted} Required"
        );
    }

    // DB @Column default without @TableColumn default (`default_on_create == false`) -> Required.
    let drop_filter_html = engine
        .render_page_html("en", "log-drop-filter", None)
        .await
        .ok_or("log-drop-filter page")?;
    assert!(extract_required_badges_from_html(&drop_filter_html)?.contains("action"));

    let pr_path = pascal_case_to_dashes("AIAgentTaskPullRequest");
    let pr_html = engine
        .render_page_html("en", &pr_path, None)
        .await
        .ok_or("AIAgentTaskPullRequest page")?;
    assert!(extract_required_badges_from_html(&pr_html)?.contains("pullRequestState"));

    // JSON / File columns are z.any() in Node's ModelSchema -> NOT badged Required.
    let saved_view_html = engine
        .render_page_html("en", "log-saved-view", None)
        .await
        .ok_or("log-saved-view page")?;
    let saved_view_badges = extract_required_badges_from_html(&saved_view_html)?;
    assert!(saved_view_badges.contains("name"));
    assert!(!saved_view_badges.contains("columns"));
    assert!(!saved_view_badges.contains("query"));

    let file_html = engine
        .render_page_html("en", "file", None)
        .await
        .ok_or("file page")?;
    assert!(!extract_required_badges_from_html(&file_html)?.contains("file"));

    // Required M2M relations appear in Model Fields with Required badge and in create examples.
    let group_html = engine
        .render_page_html("en", "workspace-user-group", None)
        .await
        .ok_or("workspace-user-group page")?;
    assert!(extract_required_badges_from_html(&group_html)?.contains("onCallDutyPolicySchedules"));

    let link_rule_html = engine
        .render_page_html("en", "network-device-link-rule", None)
        .await
        .ok_or("network-device-link-rule page")?;
    let link_rule_badges = extract_required_badges_from_html(&link_rule_html)?;
    assert!(link_rule_badges.contains("childDeviceLabels"));
    assert!(link_rule_badges.contains("parentDeviceLabels"));

    // Required secret (StatusPageSCIM.bearerToken) is badged Required and sent on create,
    // but never selected or echoed in response examples.
    let scim_path = pascal_case_to_dashes("StatusPageSCIM");
    let scim_res = engine
        .catalog
        .find_resource(&scim_path)
        .ok_or("StatusPageSCIM resource")?;
    let scim_ex = generate_model_code_examples(scim_res, ORIGIN);
    let scim_create: serde_json::Value = serde_json::from_str(&scim_ex.create_request_json)?;
    let scim_list: serde_json::Value = serde_json::from_str(&scim_ex.list_request_json)?;
    assert!(scim_create["data"].get("bearerToken").is_some());
    assert!(scim_list["select"].get("bearerToken").is_none());

    // 2. Exhaustive verification across EVERY documented resource in the catalog.
    let mut checked_pg = 0usize;
    let mut checked_ch = 0usize;
    for res in &engine.catalog.resources {
        let html = engine
            .render_page_html("en", &res.path, None)
            .await
            .ok_or_else(|| format!("missing page for {}", res.path))?;
        let badged = extract_required_badges_from_html(&html)?;

        if res.is_analytics {
            checked_ch += 1;
            assert!(
                badged.is_empty(),
                "read-only ClickHouse resource {} must not badge fields Required: {badged:?}",
                res.table_name
            );
            continue;
        }

        let pg = find_pg_table(&res.table_name)
            .ok_or_else(|| format!("missing PG table {}", res.table_name))?;
        let expected: BTreeSet<String> = pg_fields_required_on_create(pg)
            .into_iter()
            .map(ToString::to_string)
            .collect();

        assert_eq!(
            badged, expected,
            "API reference Required badges mismatch for {}",
            res.table_name
        );

        if !expected.is_empty() {
            let ex = generate_model_code_examples(res, ORIGIN);
            let create_body: serde_json::Value = serde_json::from_str(&ex.create_request_json)?;
            let data = create_body["data"]
                .as_object()
                .ok_or_else(|| format!("missing data object for {}", res.table_name))?;
            for req_field in &expected {
                assert!(
                    data.contains_key(req_field),
                    "{} create example missing required field `{req_field}` (data keys: {:?})",
                    res.table_name,
                    data.keys().collect::<Vec<_>>()
                );
            }
        }
        checked_pg += 1;
    }

    assert!(
        checked_pg >= 500,
        "expected >= 500 PG resources, got {checked_pg}"
    );
    assert!(
        checked_ch >= 10,
        "expected >= 10 CH resources, got {checked_ch}"
    );
    Ok(())
}

/// Regression for mobile Lighthouse WCAG 2.2 `target-size` (#14398): a resource page's top-bar links inside
/// `.ref-header-actions` (including `<nav data-reference-site-links>` Home/Chat/Support/GitHub)
/// must render as flex-laid-out targets at least 24x24px so adjacent mobile links never fail
/// touch-target sizing or wrap-overflow the viewport.
#[tokio::test]
async fn api_reference_header_links_meet_mobile_target_size_css() -> TestResult {
    let engine = reference(false);
    for slug in ["monitor"] {
        let html = engine
            .render_page_html("en", slug, None)
            .await
            .ok_or_else(|| format!("missing page for {slug}"))?;

        assert!(
            html.contains(r#"<nav data-reference-site-links"#),
            "{slug} must render the site links nav in the header"
        );
        assert!(
            html.contains(
                ".ref-header-actions nav{display:flex;flex-wrap:wrap;align-items:center;"
            ),
            "{slug} must style header site-links nav with wrapping flex layout"
        );
        let link_rule_prefix = ".ref-header-actions a{";
        let start = html
            .find(link_rule_prefix)
            .ok_or_else(|| format!("{slug} missing `.ref-header-actions a` CSS rule"))?;
        let rest = &html[start + link_rule_prefix.len()..];
        let end = rest
            .find('}')
            .ok_or_else(|| format!("{slug} unterminated `.ref-header-actions a` CSS rule"))?;
        let decls = &rest[..end];

        assert!(
            decls.contains("display:inline-flex") && decls.contains("align-items:center"),
            "{slug} `.ref-header-actions a` must be inline-flex centered: {decls}"
        );
        let min_height = decls
            .split(';')
            .find_map(|d| d.trim().strip_prefix("min-height:"))
            .and_then(|v| v.trim().strip_suffix("px"))
            .and_then(|n| n.parse::<u32>().ok())
            .ok_or_else(|| format!("{slug} missing numeric px min-height in `{decls}`"))?;
        assert!(
            min_height >= 24,
            "{slug} `.ref-header-actions a` min-height must be >= 24px, got {min_height}px"
        );
        let min_width = decls
            .split(';')
            .find_map(|d| d.trim().strip_prefix("min-width:"))
            .and_then(|v| v.trim().strip_suffix("px"))
            .and_then(|n| n.parse::<u32>().ok())
            .ok_or_else(|| format!("{slug} missing numeric px min-width in `{decls}`"))?;
        assert!(
            min_width >= 24,
            "{slug} `.ref-header-actions a` min-width must be >= 24px, got {min_width}px"
        );
    }
    Ok(())
}

#[tokio::test]
async fn api_reference_loads_locales_and_renders_diverse_column_types_and_categories() -> TestResult
{
    let dir = tempdir()?;
    let static_dir = dir.path().join("Static");
    let locales_dir = dir.path().join("Locales");
    std::fs::create_dir_all(&static_dir)?;
    std::fs::create_dir_all(&locales_dir)?;
    std::fs::write(
        locales_dir.join("en.json"),
        serde_json::to_string(&json!({
            "ui": { "guides": "Guides", "searchPlaceholder": "Search..." }
        }))?,
    )?;

    let engine = Arc::new(ApiReferenceEngine::new(ORIGIN, true, Some(static_dir)));
    let app = Arc::clone(&engine).into_router();
    // Render resources spanning Recurring, Restriction Times, Positive Number, Route, URL, Port,
    // Hostname, and ClickHouse/analytics resource paths so column-type slug & category branches execute.
    for path in [
        "/reference/en/resources/on-call-duty-policy-schedule-layer-user",
        "/reference/en/resources/on-call-duty-policy",
        "/reference/en/resources/scheduled-maintenance",
        "/reference/en/resources/monitor",
        "/reference/en/resources/status-page",
        "/reference/en/resources/project-smtp-config",
        "/reference/en/resources/log",
    ] {
        let resp = app
            .clone()
            .oneshot(Request::builder().uri(path).body(Body::empty())?)
            .await?;
        assert!(
            resp.status() == StatusCode::OK || resp.status() == StatusCode::NOT_FOUND,
            "{path}: {}",
            resp.status()
        );
    }
    // Render every catalog resource so all column-type slug mappings and category display labels execute.
    let mut rendered = 0usize;
    for res in &engine.catalog.resources {
        let path = format!("/reference/en/{}", res.path);
        let resp = app
            .clone()
            .oneshot(Request::builder().uri(&path).body(Body::empty())?)
            .await?;
        assert_eq!(resp.status(), StatusCode::OK, "{path}");
        rendered += 1;
    }
    assert!(rendered >= 50);
    Ok(())
}
