//! The crate's top level (`lib.rs`: the ingress's configuration, its router and its HTTP and
//! HTTPS servers) and the API reference (`api_reference.rs`), held to the nginx configuration
//! (`packages/Nginx`) and the Node APIReference (`packages/App/FeatureSet/APIReference`) they
//! port.

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use axum::response::Response;
use axum::Router;
use flate2::read::GzDecoder;
use http_body_util::BodyExt;
use ou_config::EnvSource;
use ou_frontend_host::api_reference::pascal_case_to_dashes;
use ou_frontend_host::api_reference::REFERENCE_DATA_TYPES;
use ou_frontend_host::api_reference::{
    generate_model_code_examples, ApiReferenceEngine, ReferenceCatalog, ReferenceColumnDoc,
    ReferenceResource, REFERENCE_SEARCH_INDEX_CACHE_CONTROL, REFERENCE_STATIC_CACHE_CONTROL,
};
use ou_frontend_host::build_ingress_router;
use ou_frontend_host::ingress::EdgeRateLimiter;
use ou_frontend_host::ingress::{redact_referer, resolve_forwarded_proto};
use ou_frontend_host::{FrontendHostServer, FrontendHostState, IngressConfig};
use ou_schema_ir::{find_pg_table, pg_fields_required_on_create};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::convert::Infallible;
use std::io::Read;
use std::net::IpAddr;
use std::net::SocketAddr;
use std::sync::Arc;
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const ORIGIN: &str = "https://oneuptime.test";

/// The reference's minimal 404 page, in `lang`, written `dir`.
fn not_found_page(lang: &str, dir: &str) -> String {
    format!(
        r#"<!DOCTYPE html><html lang="{lang}" dir="{dir}"><head><meta charset="utf-8"><title>Page not found | OneUptime API Reference</title></head><body><h1>404 - Page not found</h1></body></html>"#
    )
}

fn reference(is_billing_enabled: bool) -> Arc<ApiReferenceEngine> {
    Arc::new(ApiReferenceEngine::new(
        format!("{ORIGIN}/"),
        is_billing_enabled,
        None,
    ))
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
    assert!(first.starts_with("<!DOCTYPE html>\n<html lang=\"de\" dir=\"ltr\">"));
    assert!(first.contains("<title>Pagination | OneUptime API Reference</title>"));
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
    assert!(master.starts_with("<!DOCTYPE html>\n<html lang=\"fa\" dir=\"rtl\">"));
    assert!(master.contains(
        "<h1>Master Admin APIs</h1>\n<p>Self-hosted Master Admin API authentication and endpoints.</p>"
    ));
    Ok(())
}

/// A link in a page's running text (a paragraph, a list, a table) is underlined, not told
/// apart by its colour alone: the accent on the text's colour is 2.83:1, under the 3:1 that a
/// link with no other mark needs (WCAG 1.4.1, Lighthouse's `link-in-text-block`). The
/// introduction links other pages from its paragraphs.
#[tokio::test]
async fn links_in_running_text_are_underlined() -> TestResult {
    let introduction = reference(false)
        .render_page_html("en", "introduction", None)
        .await
        .ok_or("the introduction is a page")?;
    let content = introduction
        .split_once("<div class=\"ref-content\">")
        .ok_or("the introduction has content")?
        .1;
    assert!(content.contains("<a href=\"/reference/en/authentication\">"));
    assert!(introduction.contains(
        ".ref-main p a,.ref-main li a,.ref-main td a{text-decoration:underline;text-underline-offset:2px}"
    ));
    // The sidebar's, the header's and the cards' links stay as they are.
    assert!(introduction.contains("a{color:var(--accent);text-decoration:none}"));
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
    assert_eq!(payload.hash, hex::encode(Sha256::digest(&payload.body)));
    assert_eq!(payload.etag(false), format!("\"{}\"", payload.hash));
    assert_eq!(payload.etag(true), format!("\"{}-gzip\"", payload.hash));
    let mut unzipped = Vec::new();
    GzDecoder::new(payload.gzip.as_ref()).read_to_end(&mut unzipped)?;
    assert_eq!(unzipped, payload.body.to_vec());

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
    assert_eq!(bytes_of(raw).await?, payload.body.to_vec());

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
    assert_eq!(bytes_of(gzipped).await?, payload.gzip.to_vec());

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
    ] {
        let response = answer(&app, get(uri, &[])?).await?;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(
            header_of(&response, "content-type"),
            Some("text/html; charset=utf-8"),
            "{uri}"
        );
        assert_eq!(text_of(response).await?, not_found_page(lang, dir), "{uri}");
    }
    let page = answer(&app, get("/reference/ja/errors", &[])?).await?;
    assert_eq!(page.status(), StatusCode::OK);
    assert_eq!(
        header_of(&page, "content-type"),
        Some("text/html; charset=utf-8")
    );
    assert!(text_of(page).await?.contains("<h1>Errors</h1>"));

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
    let none = reference(true).into_router();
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

/// A TLS client that takes any certificate: the ingress's own is self-signed.
#[derive(Debug)]
struct AnyCertificate;

impl rustls::client::danger::ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(
        &self,
        _end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &rustls::pki_types::CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &rustls::pki_types::CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        vec![
            rustls::SignatureScheme::ECDSA_NISTP256_SHA256,
            rustls::SignatureScheme::ECDSA_NISTP384_SHA384,
            rustls::SignatureScheme::RSA_PSS_SHA256,
            rustls::SignatureScheme::RSA_PKCS1_SHA256,
            rustls::SignatureScheme::ED25519,
        ]
    }
}

/// Sends `request` over TLS to the server at `server`, from `client` (one of this host's
/// loopback addresses), and reads the answer to its end.
async fn https_exchange(
    server: SocketAddr,
    client: [u8; 4],
    request: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let socket = tokio::net::TcpSocket::new_v4()?;
    socket.bind(SocketAddr::from((client, 0)))?;
    let tcp = socket.connect(server).await?;
    let provider = ou_frontend_host::tls::TlsPolicy::default().build_crypto_provider();
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AnyCertificate))
        .with_no_client_auth();
    let mut tls = tokio_rustls::TlsConnector::from(Arc::new(config))
        .connect(rustls::pki_types::ServerName::try_from("localhost")?, tcp)
        .await?;
    tls.write_all(request.as_bytes()).await?;
    let mut answer = Vec::new();
    tls.read_to_end(&mut answer).await?;
    Ok(String::from_utf8(answer)?)
}

/// The HTTPS listener hands each request the address it came from, as the HTTP one does, so
/// the edge rate limit (nginx's `limit_req_zone $binary_remote_addr`) counts every client
/// apart: every HTTPS client was counted as one, 127.0.0.1.
#[tokio::test]
async fn https_requests_carry_their_clients_address() -> TestResult {
    let config = IngressConfig {
        edge_rate_limit_enabled: true,
        ..IngressConfig::default()
    };
    let state = Arc::new(FrontendHostState {
        rate_limiter: Arc::new(EdgeRateLimiter::new(0.1, 1.0)),
        ..FrontendHostState::new(config)?
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let server = listener.local_addr()?;
    let (stop, stopped) = oneshot::channel();
    let host = FrontendHostServer::new(Arc::clone(&state));
    let serving = tokio::spawn(async move { host.serve_https_on(listener, stopped).await });

    let request =
        "GET /status-page-api/overview HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
    let first = https_exchange(server, [127, 0, 0, 1], request).await?;
    let again = https_exchange(server, [127, 0, 0, 1], request).await?;
    let other_client = https_exchange(server, [127, 0, 0, 2], request).await?;
    assert!(!first.starts_with("HTTP/1.1 429"), "{first}");
    assert!(
        again.starts_with("HTTP/1.1 429 Too Many Requests\r\n"),
        "{again}"
    );
    assert!(!other_client.starts_with("HTTP/1.1 429"), "{other_client}");

    let _ = stop.send(());
    assert_eq!(serving.await??.len(), 3);
    Ok(())
}

/// A state built from the environment `pairs`, and its router as the HTTP listener (7849)
/// serves it.
fn ingress(
    pairs: &[(&str, &str)],
) -> Result<(Arc<FrontendHostState>, Router), Box<dyn std::error::Error>> {
    let state = Arc::new(FrontendHostState::new(config_of(pairs))?);
    Ok((Arc::clone(&state), build_ingress_router(state, false)))
}

/// `get`, as from `peer`.
fn get_from(
    peer: SocketAddr,
    uri: &str,
    headers: &[(&str, &str)],
) -> Result<Request<Body>, axum::http::Error> {
    let mut request = get(uri, headers)?;
    request.extensions_mut().insert(ConnectInfo(peer));
    Ok(request)
}

/// nginx's `/nginx_status` (`allow 127.0.0.1; allow ::1; deny all;`) goes by the address the
/// connection came from and nothing else: a header that names one is no address, and a request
/// that came with none is denied.
#[tokio::test]
async fn nginx_status_answers_loopback_connections_alone() -> TestResult {
    let (state, app) = ingress(&[])?;
    state
        .metrics
        .accepts
        .store(7, std::sync::atomic::Ordering::Relaxed);
    state
        .metrics
        .requests
        .store(9, std::sync::atomic::Ordering::Relaxed);
    for peer in ["127.0.0.1:50000", "[::1]:50000"] {
        let response = answer(
            &app,
            get_from(
                peer.parse()?,
                "/nginx_status",
                &[("x-peer-ip", "203.0.113.9")],
            )?,
        )
        .await?;
        assert_eq!(response.status(), StatusCode::OK, "{peer}");
        assert_eq!(
            header_of(&response, "content-type"),
            Some("text/plain; charset=utf-8")
        );
        assert_eq!(
            text_of(response).await?,
            "Active connections: 0 \nserver accepts handled requests\n 7 7 9 \nReading: 0 Writing: 0 Waiting: 0 \n"
        );
    }
    for request in [
        get_from(
            "192.0.2.7:50000".parse()?,
            "/nginx_status",
            &[("x-peer-ip", "127.0.0.1")],
        )?,
        get("/nginx_status", &[("x-peer-ip", "127.0.0.1")])?,
        get("/nginx_status", &[])?,
    ] {
        let response = answer(&app, request).await?;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(text_of(response).await?, "Forbidden");
    }
    Ok(())
}

/// The configuration of an environment that sets `pairs` alone.
fn config_of(pairs: &[(&str, &str)]) -> IngressConfig {
    IngressConfig::from_env(&EnvSource::from_pairs(pairs.iter().copied()))
}

/// EnvironmentConfig.ts's HttpProtocol: exactly "https" or "http", and http for anything else,
/// unset included - as the frontends read it. The public origin is built from it, so the
/// reference's and the docs' addresses say http on an install that never said https.
#[test]
fn http_protocol_is_exactly_https_or_http() {
    for (raw, protocol) in [
        (None, "http"),
        (Some(""), "http"),
        (Some("   "), "http"),
        (Some("http"), "http"),
        (Some("https"), "https"),
        (Some("HTTPS"), "http"),
        (Some(" https"), "http"),
        (Some("https "), "http"),
        (Some("ftp"), "http"),
    ] {
        let pairs: Vec<(&str, &str)> = raw
            .map(|value| ("HTTP_PROTOCOL", value))
            .into_iter()
            .chain([("HOST", "oneuptime.test")])
            .collect();
        let config = config_of(&pairs);
        assert_eq!(config.http_protocol, protocol, "{raw:?}");
        assert_eq!(
            config.public_origin(),
            format!("{protocol}://oneuptime.test"),
            "{raw:?}"
        );
    }
    let defaults = IngressConfig::default();
    assert_eq!(defaults.http_protocol, "http");
    assert_eq!(defaults.public_origin(), "http://localhost");
    assert_eq!(format!("{defaults:?}"), format!("{:?}", config_of(&[])));
}

/// BillingConfig.ts reads BILLING_ENABLED exactly: "true" turns billing on, any other spelling
/// leaves it off. envsubst-on-templates.sh keeps the status-page cache, the edge rate limit,
/// OTLP over gRPC and the PROXY protocol only for exactly "true": unset, each is off.
#[test]
fn switches_are_on_for_exactly_true() {
    let off = config_of(&[]);
    assert!(!off.billing_enabled);
    assert!(!off.status_page_micro_cache_enabled);
    assert!(!off.edge_rate_limit_enabled);
    assert!(!off.listener_topology.otlp_grpc_enabled);
    assert!(!off.listener_topology.proxy_protocol_enabled);
    let switches = [
        "BILLING_ENABLED",
        "NGINX_STATUS_PAGE_PROXY_CACHE",
        "NGINX_EDGE_RATE_LIMIT",
        "NGINX_OTLP_GRPC",
        "NGINX_PROXY_PROTOCOL",
    ];
    let on = config_of(&switches.map(|name| (name, "true")));
    assert!(on.billing_enabled);
    assert!(on.status_page_micro_cache_enabled);
    assert!(on.edge_rate_limit_enabled);
    assert!(on.listener_topology.otlp_grpc_enabled);
    assert!(on.listener_topology.proxy_protocol_enabled);
    for spelling in ["TRUE", "True", " true", "true ", "1", "yes", "on", "false"] {
        let config = config_of(&switches.map(|name| (name, spelling)));
        assert!(!config.billing_enabled, "{spelling:?}");
        assert!(!config.status_page_micro_cache_enabled, "{spelling:?}");
        assert!(!config.edge_rate_limit_enabled, "{spelling:?}");
        assert!(!config.listener_topology.otlp_grpc_enabled, "{spelling:?}");
        assert!(
            !config.listener_topology.proxy_protocol_enabled,
            "{spelling:?}"
        );
    }
}

/// nginx's `map "${NGINX_INGEST_ACCESS_LOG}" $ingest_access_log`: "off", "false", "0" and "no"
/// turn the ingest access log off, in any case (a map matches strings without regard to it);
/// anything else, unset included, keeps it on.
#[test]
fn ingest_access_log_is_off_for_what_nginx_maps_off() {
    assert!(config_of(&[]).ingest_access_log_enabled);
    for value in ["off", "OFF", "Off", "false", "FALSE", "0", "no", "No"] {
        assert!(
            !config_of(&[("NGINX_INGEST_ACCESS_LOG", value)]).ingest_access_log_enabled,
            "{value:?}"
        );
    }
    for value in [
        "", "on", "true", "1", "yes", " off", "off ", "nope", "disabled",
    ] {
        assert!(
            config_of(&[("NGINX_INGEST_ACCESS_LOG", value)]).ingest_access_log_enabled,
            "{value:?}"
        );
    }
}

/// NGINX_LISTEN_ADDRESS is written before the port in nginx's `listen` (config.example.env:
/// "0.0.0.0:" for IPv4 alone, "[::]:" for IPv6 alone): an IPv6 address is in brackets.
#[test]
fn the_listen_address_is_read_as_nginx_listen_reads_it() -> TestResult {
    for (raw, address) in [
        ("0.0.0.0:", Some("0.0.0.0")),
        ("127.0.0.1:", Some("127.0.0.1")),
        ("[::]:", Some("::")),
        ("[::1]:", Some("::1")),
        ("[2001:db8::7]:", Some("2001:db8::7")),
        ("", None),
        ("   ", None),
        ("localhost:", None),
        ("[::1", None),
    ] {
        let expected: Option<IpAddr> = address.map(str::parse).transpose()?;
        assert_eq!(
            config_of(&[("NGINX_LISTEN_ADDRESS", raw)])
                .listener_topology
                .explicit_bind_addr,
            expected,
            "{raw:?}"
        );
    }
    Ok(())
}

/// AcmeChallengeAPI.ts answers a token with its key authorization as Response.sendTextResponse
/// sends text (plain, nosniff, nothing said about caching), and an unknown one with the
/// NotFoundException Express's error handler answers in JSON. Each carries the request's id.
#[tokio::test]
async fn acme_challenges_are_answered_as_the_app_answers_them() -> TestResult {
    let (state, app) = ingress(&[])?;
    state.acme_challenges.set("tok-1", "tok-1.thumbprint");
    let found = answer(
        &app,
        get(
            "/.well-known/acme-challenge/tok-1",
            &[("x-request-id", "0123abcd-req")],
        )?,
    )
    .await?;
    assert_eq!(found.status(), StatusCode::OK);
    assert_eq!(
        header_of(&found, "content-type"),
        Some("text/plain; charset=utf-8")
    );
    assert_eq!(header_of(&found, "x-content-type-options"), Some("nosniff"));
    assert_eq!(header_of(&found, "cache-control"), None);
    assert_eq!(header_of(&found, "x-request-id"), Some("0123abcd-req"));
    assert_eq!(text_of(found).await?, "tok-1.thumbprint");

    let missing = answer(&app, get("/.well-known/acme-challenge/tok-2", &[])?).await?;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        header_of(&missing, "content-type"),
        Some("application/json; charset=utf-8")
    );
    assert_eq!(header_of(&missing, "cache-control"), None);
    let id = header_of(&missing, "x-request-id").ok_or("no request id")?;
    assert!(
        id.len() == 32 && id.chars().all(|c| c.is_ascii_hexdigit()),
        "{id}"
    );
    assert_eq!(
        text_of(missing).await?,
        r#"{"error":"Challenge not found"}"#
    );
    Ok(())
}

/// nginx sends X-Forwarded-Proto to the App (`proxy_set_header`), never to the client.
#[tokio::test]
async fn answers_do_not_say_x_forwarded_proto() -> TestResult {
    let (_, app) = ingress(&[])?;
    for headers in [
        &[("host", "localhost")][..],
        &[("host", "localhost"), ("x-forwarded-proto", "https")][..],
    ] {
        let response = answer(
            &app,
            get_from("127.0.0.1:50000".parse()?, "/dashboard", headers)?,
        )
        .await?;
        assert_eq!(
            header_of(&response, "x-forwarded-proto"),
            None,
            "{headers:?}"
        );
    }
    Ok(())
}

#[test]
fn the_state_says_what_it_serves() -> TestResult {
    let state = FrontendHostState::new(config_of(&[
        ("HOST", "oneuptime.test"),
        ("BILLING_ENABLED", "true"),
    ]))?;
    assert_eq!(
        format!("{state:?}"),
        "FrontendHostState { primary_host: \"oneuptime.test\", billing_enabled: true }"
    );
    let server = FrontendHostServer::new(Arc::new(state));
    assert_eq!(
        server.state().config.public_origin(),
        "http://oneuptime.test"
    );
    Ok(())
}

/// The ingress's own routes: liveness always, readiness once the certificates are in (or the
/// start-up grace is over), and the two sitemaps the sitemap index lists at the site's root.
#[tokio::test]
async fn the_core_routes_answer_for_the_ingress_itself() -> TestResult {
    let (state, app) = ingress(&[("HOST", "oneuptime.test")])?;
    let live = answer(&app, get("/healthz/live", &[])?).await?;
    assert_eq!(live.status(), StatusCode::OK);
    assert_eq!(text_of(live).await?, "ok");
    let syncing = answer(&app, get("/healthz/ready", &[])?).await?;
    assert_eq!(syncing.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(text_of(syncing).await?, "syncing certificates");
    state.sni_resolver.readiness().mark_synced();
    let ready = answer(&app, get("/healthz/ready", &[])?).await?;
    assert_eq!(ready.status(), StatusCode::OK);
    assert_eq!(text_of(ready).await?, "ready");

    for (uri, xml) in [
        ("/sitemap-docs.xml", state.docs.generate_sitemap_xml()),
        (
            "/sitemap-reference.xml",
            state.api_reference.generate_sitemap_xml(),
        ),
    ] {
        let response = answer(&app, get(uri, &[])?).await?;
        assert_eq!(response.status(), StatusCode::OK, "{uri}");
        assert_eq!(
            header_of(&response, "content-type"),
            Some("application/xml; charset=utf-8")
        );
        assert_eq!(
            header_of(&response, "cache-control"),
            Some("public, max-age=600")
        );
        assert_eq!(text_of(response).await?, xml, "{uri}");
    }
    Ok(())
}

/// A custom domain over HTTP on the billing build is sent to HTTPS, as nginx's
/// `return 301 https://$host$request_uri`; a client past the edge rate limit is refused.
/// Each answer carries the request's id.
#[tokio::test]
async fn the_fallback_redirects_and_limits_before_it_serves() -> TestResult {
    let (_, cloud) = ingress(&[("HOST", "oneuptime.test"), ("BILLING_ENABLED", "true")])?;
    let redirect = answer(
        &cloud,
        get_from(
            "192.0.2.1:50000".parse()?,
            "/incidents?page=2",
            &[
                ("host", "Status.Customer.TEST"),
                ("x-request-id", "abcdef01-redirect"),
            ],
        )?,
    )
    .await?;
    assert_eq!(redirect.status(), StatusCode::MOVED_PERMANENTLY);
    assert_eq!(
        header_of(&redirect, "location"),
        Some("https://status.customer.test/incidents?page=2")
    );
    assert_eq!(
        header_of(&redirect, "x-request-id"),
        Some("abcdef01-redirect")
    );

    let state = Arc::new(FrontendHostState {
        rate_limiter: Arc::new(EdgeRateLimiter::new(0.1, 1.0)),
        ..FrontendHostState::new(config_of(&[("NGINX_EDGE_RATE_LIMIT", "true")]))?
    });
    let app = build_ingress_router(state, false);
    let client: SocketAddr = "192.0.2.1:50000".parse()?;
    let request = || {
        get_from(
            client,
            "/public-dashboard-api/overview",
            &[("host", "localhost"), ("x-request-id", "abcdef01-limited")],
        )
    };
    let first = answer(&app, request()?).await?;
    assert_ne!(first.status(), StatusCode::TOO_MANY_REQUESTS);
    let refused = answer(&app, request()?).await?;
    assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(header_of(&refused, "retry-after"), Some("1"));
    assert_eq!(
        header_of(&refused, "x-request-id"),
        Some("abcdef01-limited")
    );
    assert_eq!(
        text_of(refused).await?,
        r#"{"error":"Too many requests. Please slow down and try again."}"#
    );
    Ok(())
}

/// An event's fields, by name, in the order it gives them.
type Fields = Vec<(String, String)>;

/// The events of the `ou_frontend_host::access` target.
#[derive(Debug, Clone, Default)]
struct AccessLog(Arc<parking_lot::Mutex<Vec<Fields>>>);

struct FieldsOf<'a>(&'a mut Fields);

impl tracing::field::Visit for FieldsOf<'_> {
    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        self.0.push((field.name().to_string(), value.to_string()));
    }

    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0
            .push((field.name().to_string(), format!("{value:?}")));
    }
}

impl tracing::Subscriber for AccessLog {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        metadata.target() == "ou_frontend_host::access"
    }

    fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        let mut fields = vec![("level".to_string(), event.metadata().level().to_string())];
        event.record(&mut FieldsOf(&mut fields));
        self.0.lock().push(fields);
    }

    fn enter(&self, _span: &tracing::span::Id) {}

    fn exit(&self, _span: &tracing::span::Id) {}
}

/// Every request the fallback serves is logged with its id, the scheme the visitor used, the
/// address it came from with any token redacted, and its path; a request whose address is a
/// credential is not logged at all.
#[tokio::test]
async fn the_fallback_logs_what_it_serves() -> TestResult {
    let log = AccessLog::default();
    let _logging = tracing::subscriber::set_default(log.clone());
    let (_, app) = ingress(&[])?;
    let referer = "https://status.example.test/page?token=secret-1&x=2";
    let served = answer(
        &app,
        get_from(
            "127.0.0.1:50000".parse()?,
            "/dashboard?tab=1",
            &[
                ("host", "localhost"),
                ("x-request-id", "abcdef01-logged"),
                ("x-forwarded-proto", "https"),
                ("referer", referer),
            ],
        )?,
    )
    .await?;
    assert_eq!(header_of(&served, "x-request-id"), Some("abcdef01-logged"));
    let credential = answer(
        &app,
        get_from(
            "127.0.0.1:50000".parse()?,
            "/api/blocklist-feed/token-1",
            &[("host", "localhost")],
        )?,
    )
    .await?;
    assert!(header_of(&credential, "x-request-id").is_some());
    let unreferred = answer(
        &app,
        get_from(
            "127.0.0.1:50000".parse()?,
            "/accounts",
            &[("host", "localhost")],
        )?,
    )
    .await?;
    let unreferred_id = header_of(&unreferred, "x-request-id")
        .ok_or("no request id")?
        .to_string();

    let field = |name: &str, value: &str| (name.to_string(), value.to_string());
    assert_eq!(
        *log.0.lock(),
        vec![
            vec![
                field("level", "DEBUG"),
                field("message", "ingress request"),
                field("request_id", "abcdef01-logged"),
                field("proto", resolve_forwarded_proto(Some("https"), false)),
                field("referer", &redact_referer(referer)),
                field("path", "/dashboard"),
            ],
            vec![
                field("level", "DEBUG"),
                field("message", "ingress request"),
                field("request_id", &unreferred_id),
                field("proto", "http"),
                field("referer", "-"),
                field("path", "/accounts"),
            ],
        ]
    );
    assert_ne!(redact_referer(referer), referer);
    Ok(())
}

/// With no tracing subscriber, the access log goes to the `log` logger (tracing's `log`
/// feature), and serving is the same for it. What the log says is held above.
#[tokio::test]
async fn the_access_log_goes_to_a_log_logger_without_a_subscriber() -> TestResult {
    ou_testkit::trace_everything();
    let (_, app) = ingress(&[])?;
    let response = answer(
        &app,
        get_from(
            "127.0.0.1:50000".parse()?,
            "/dashboard",
            &[
                ("host", "localhost"),
                ("x-request-id", "abcdef01-to-log"),
                ("referer", "https://status.example.test/?token=secret-2"),
            ],
        )?,
    )
    .await?;
    assert_eq!(
        header_of(&response, "x-request-id"),
        Some("abcdef01-to-log")
    );
    assert_eq!(header_of(&response, "x-forwarded-proto"), None);
    Ok(())
}

/// A connection that is no TLS client gets no answer and leaves no handshake behind, and the
/// listener goes on; so it does past a failed accept. The HTTP listener hands each request
/// its address too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_listeners_go_on_past_what_they_cannot_take() -> TestResult {
    let (state, _) = ingress(&[])?;
    let host = FrontendHostServer::new(Arc::clone(&state));

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let (stop, stopped) = oneshot::channel();
    let https = host.clone();
    let serving = tokio::spawn(async move { https.serve_https_on(listener, stopped).await });
    let mut plain = tokio::net::TcpStream::connect(address).await?;
    plain
        .write_all(b"GET /healthz/live HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await?;
    let mut nothing = Vec::new();
    let _ = plain.read_to_end(&mut nothing).await;
    assert!(!String::from_utf8_lossy(&nothing).contains("HTTP/1.1"));
    let request = "GET /healthz/live HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
    let live = https_exchange(address, [127, 0, 0, 1], request).await?;
    assert!(live.starts_with("HTTP/1.1 200 OK\r\n"), "{live}");
    let _ = stop.send(());
    assert_eq!(serving.await??.len(), 1);
    assert_eq!(
        state
            .metrics
            .accepts
            .load(std::sync::atomic::Ordering::Relaxed),
        2
    );
    assert_eq!(
        state
            .metrics
            .active_connections
            .load(std::sync::atomic::Ordering::Relaxed),
        0
    );

    // A socket accept() refuses (a datagram socket, which is readable once a datagram is in):
    // each accept fails, and the listener goes on until it is told to stop.
    let datagrams = std::net::UdpSocket::bind("127.0.0.1:0")?;
    let datagram_address = datagrams.local_addr()?;
    let refusing = std::net::TcpListener::from(std::os::fd::OwnedFd::from(datagrams));
    refusing.set_nonblocking(true)?;
    let refusing = TcpListener::from_std(refusing)?;
    std::net::UdpSocket::bind("127.0.0.1:0")?.send_to(b"not a connection", datagram_address)?;
    let (stop, stopped) = oneshot::channel();
    let https = host.clone();
    let serving = tokio::spawn(async move { https.serve_https_on(refusing, stopped).await });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let _ = stop.send(());
    assert!(serving.await??.is_empty());
    assert_eq!(
        state
            .metrics
            .accepts
            .load(std::sync::atomic::Ordering::Relaxed),
        2
    );

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let (stop, stopped) = oneshot::channel();
    let http = host.clone();
    let serving = tokio::spawn(async move { http.serve_http_on(listener, stopped).await });
    let mut client = tokio::net::TcpStream::connect(address).await?;
    client
        .write_all(b"GET /nginx_status HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await?;
    let mut status = Vec::new();
    client.read_to_end(&mut status).await?;
    let status = String::from_utf8(status)?;
    assert!(status.starts_with("HTTP/1.1 200 OK\r\n"), "{status}");
    assert!(
        status.ends_with("Reading: 0 Writing: 0 Waiting: 0 \n"),
        "{status}"
    );
    let _ = stop.send(());
    serving.await??;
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
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(
            header_of(&response, "content-type"),
            Some("text/html; charset=utf-8"),
            "{uri}"
        );
        assert_eq!(
            text_of(response).await?,
            not_found_page("en", "ltr"),
            "{uri}"
        );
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

/// DataTypes.ts's 51 data types, in its order, each a page at its own path. Domain's is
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
    assert!(data_type.contains("<h1>Domain</h1>\n<p>A domain name type (e.g., example.com).</p>"));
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
    let featured_section = page
        .split_once("data-section=\"featured\"")
        .and_then(|(_, rest)| rest.split_once("</section>"))
        .map(|(sec, _)| sec)
        .ok_or("missing featured section")?;
    let mut last_pos = 0usize;
    for (name, path) in &featured {
        let needle = format!("href=\"/reference/de/{path}\">{name}</a>");
        let pos = featured_section[last_pos..]
            .find(&needle)
            .ok_or_else(|| format!("missing featured link `{needle}` in {featured_section}"))?;
        last_pos += pos + needle.len();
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
        serde_json::from_slice(&reference(true).get_search_index_payload("en").body)?;
    let self_hosted: serde_json::Value =
        serde_json::from_slice(&reference(false).get_search_index_payload("ko").body)?;
    assert_eq!(cloud["lang"], "en");
    assert_eq!(self_hosted["lang"], "ko");
    let entries =
        |index: &serde_json::Value| index["entries"].as_array().cloned().unwrap_or_default();
    let ko_entries = entries(&self_hosted);
    let en_entries = entries(&cloud);
    assert!(ko_entries.iter().any(|entry| {
        entry["name"] == "Master Admin APIs"
            && entry["slug"] == "master-admin-apis"
            && entry["section"] == "Guides"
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
    let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(std::path::Path::parent)
        .and_then(std::path::Path::parent)
        .ok_or("repo root")?;
    let static_root = repo_root.join("packages/App/FeatureSet/APIReference/Static");
    let engine = Arc::new(ApiReferenceEngine::new(
        ORIGIN,
        true,
        static_root.is_dir().then_some(static_root.clone()),
    ));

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
        ("authentication", "APIKey"),
        ("pagination", "countUpTo"),
        ("errors", "403"),
        ("permissions", "readableColumnsOnly"),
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
        serde_json::from_slice(&engine.get_search_index_payload("en").body)?;
    let monitor_entry = idx["entries"]
        .as_array()
        .ok_or("entries array")?
        .iter()
        .find(|e| e["slug"] == "monitor")
        .ok_or("monitor search entry")?;
    assert_eq!(monitor_entry["name"], "Monitor");
    assert_eq!(monitor_entry["apiPath"], "/api/monitor");

    // 5. `/reference/fonts/*` and `/reference/favicon.ico` serve 200 when static root exists.
    if static_root.is_dir() {
        let app = Arc::clone(&engine).into_router();
        let fav = answer(&app, get("/reference/favicon.ico", &[])?).await?;
        assert_eq!(fav.status(), StatusCode::OK);
        let font = answer(
            &app,
            get("/reference/fonts/JetBrainsMono-Regular.woff2", &[])?,
        )
        .await?;
        assert_eq!(font.status(), StatusCode::OK);
    }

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
