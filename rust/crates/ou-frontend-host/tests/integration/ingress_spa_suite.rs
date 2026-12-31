//! Pins `ou_frontend_host::ingress` and `ou_frontend_host::spa` to what they port: nginx's
//! ingress (packages/Nginx/default.conf.template, nginx.conf, packages/Nginx/Tests) and the
//! App's frontend host (packages/App/FeatureSet/Frontend, packages/App/FeatureSet/Install).

use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode, Uri};
use ou_frontend_host::feeds::{StatusPageMaintenanceFeedData, StatusPageRssFeedData};
use ou_frontend_host::ingress::serve_static_file_with_headers;
use ou_frontend_host::public_pages::read_stylesheet_classes;
use ou_frontend_host::spa::{
    CustomDomainKind, DefaultProductBrandingProvider, Feed, FrontendDomainResolver,
    InMemoryFrontendResolver, PageFeeds, PublicDashboardDocumentMeta, StatusPageDocumentMeta,
};
use ou_frontend_host::testing::{Dashboard, Page, Pages, Store};
use ou_security::{
    InMemoryRateLimitStore, ManualClock, OnCallCalendarFeedRateLimit,
    OnCallCalendarFeedRateLimitConfig,
};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Each named `async fn(Store) -> TestResult` as two tests: `name::in_memory`, over the
/// in-memory resolver, and `name::on_postgres`, over Node's rows.
macro_rules! over_each_store {
    ($($name:ident),* $(,)?) => {
        $(
            mod $name {
                #[tokio::test]
                async fn in_memory() -> super::TestResult {
                    super::$name(super::Store::Memory).await
                }

                #[tokio::test]
                async fn on_postgres() -> super::TestResult {
                    super::$name(super::Store::Postgres).await
                }
            }
        )*
    };
}

over_each_store!(
    feeds_and_llms_txt_answer_only_for_a_page_that_answers,
    a_domains_feeds_and_form_are_told_by_the_host_asked_for,
    a_pages_feeds_are_counted_per_page_and_address,
);

/// Reads a response's body as text.
async fn body_text(
    response: axum::response::Response,
) -> Result<String, Box<dyn std::error::Error>> {
    use http_body_util::BodyExt;

    let bytes = response.into_body().collect().await?.to_bytes();
    Ok(String::from_utf8(bytes.to_vec())?)
}

/// A response header as text, or None.
fn header_of(response: &axum::response::Response, name: &str) -> Option<String> {
    response
        .headers()
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
}

/// PrecompressedFiles.acceptedEncodings splits a parameter at every `=`: a bare `q` weighs
/// `Number("")`, 0, and `q=0.5=1` weighs 0.5.
#[test]
fn accept_encoding_parameters_are_read_as_node_reads_them() {
    use ou_frontend_host::ingress::{accepted_encodings, PrecompressedEncoding};

    assert!(accepted_encodings(Some("gzip;q")).is_empty());
    assert_eq!(
        accepted_encodings(Some("br;q=0.5=1, gzip;q=0.4")),
        vec![PrecompressedEncoding::Brotli, PrecompressedEncoding::Gzip]
    );
}

/// Un-gzips `body`.
fn gunzip(body: &[u8]) -> Result<Vec<u8>, std::io::Error> {
    use std::io::Read;

    let mut plain = Vec::new();
    flate2::read::GzDecoder::new(body).read_to_end(&mut plain)?;
    Ok(plain)
}

/// A file the App sends as it is - none of its encodings is one the browser takes - goes
/// through nginx's gzip (`gzip_min_length 1000`, `gzip_vary on`, every compressible extension's
/// type in `gzip_types`): compressed for a browser that takes gzip, and said to vary by
/// Accept-Encoding whether or not it is.
#[tokio::test]
async fn a_file_sent_as_it_is_is_gzipped_and_varied_as_nginx_does() -> TestResult {
    use ou_frontend_host::ingress::serve_precompressed_file;

    let dir = tempfile::tempdir()?;
    let big = "console.log('at least gzip_min_length');\n".repeat(40);
    std::fs::write(dir.path().join("only-br.js"), &big)?;
    std::fs::write(dir.path().join("only-br.js.br"), b"brotli")?;
    std::fs::write(dir.path().join("plain.js"), &big)?;
    std::fs::write(dir.path().join("small.js"), "console.log(1);")?;
    let cache_control = "public, max-age=0, must-revalidate";

    // Only a .br beside it, for a browser that takes gzip and not brotli.
    let gzipped = serve_precompressed_file(
        dir.path(),
        "only-br.js",
        Some("gzip, br;q=0"),
        cache_control,
    )
    .ok_or("only-br.js")?;
    assert_eq!(
        header_of(&gzipped, "content-encoding").as_deref(),
        Some("gzip")
    );
    assert_eq!(
        header_of(&gzipped, "vary").as_deref(),
        Some("Accept-Encoding")
    );
    let body = axum::body::to_bytes(gzipped.into_body(), usize::MAX).await?;
    assert_eq!(gunzip(&body)?, big.as_bytes());

    // Nothing beside it, for a browser that takes no gzip: as it is, varied all the same.
    let as_it_is =
        serve_precompressed_file(dir.path(), "plain.js", Some("identity"), cache_control)
            .ok_or("plain.js")?;
    assert_eq!(header_of(&as_it_is, "content-encoding"), None);
    assert_eq!(
        header_of(&as_it_is, "vary").as_deref(),
        Some("Accept-Encoding")
    );
    assert_eq!(body_text(as_it_is).await?, big);

    // Under gzip_min_length nginx compresses nothing, and says nothing of it.
    let small = serve_precompressed_file(dir.path(), "small.js", Some("gzip"), cache_control)
        .ok_or("small.js")?;
    assert_eq!(header_of(&small, "content-encoding"), None);
    assert_eq!(header_of(&small, "vary"), None);
    assert_eq!(body_text(small).await?, "console.log(1);");
    Ok(())
}

/// The Content-Type Express gives a file (`res.type` and `send`, with mime@1): a charset only for
/// text/*, application/javascript and application/json, so none for XML or a web manifest.
#[test]
fn xml_and_web_manifests_carry_no_charset() {
    use ou_frontend_host::ingress::content_type_for_path;
    use std::path::Path;

    assert_eq!(
        content_type_for_path(Path::new("sitemap.xml")),
        "application/xml"
    );
    assert_eq!(
        content_type_for_path(Path::new("site.webmanifest")),
        "application/manifest+json"
    );
}

/// ProductBrandingUtil.replaceProductName: `OneUptime` as a word of its own -
/// `/(^|[^A-Za-z0-9_\-/.@])OneUptime(s?)(?![A-Za-z0-9_/@]|\.[A-Za-z0-9])/g` - its plural or
/// genitive "s" kept, and never inside a domain, an address, a path or a handle.
#[test]
fn the_product_name_is_replaced_where_node_replaces_it() {
    use ou_frontend_host::spa::replace_product_name_words;

    for (text, renamed) in [
        ("OneUptime", "Acme"),
        (
            "Welcome to OneUptime Dashboard",
            "Welcome to Acme Dashboard",
        ),
        ("OneUptime's incidents", "Acme's incidents"),
        ("All OneUptimes report here", "All Acmes report here"),
        ("Use OneUptime. Then rest.", "Use Acme. Then rest."),
        ("(OneUptime), \"OneUptime\"", "(Acme), \"Acme\""),
        ("OneUptime OneUptime", "Acme Acme"),
        ("\u{e9}OneUptime", "\u{e9}Acme"),
        ("OneUptime-powered", "Acme-powered"),
        // Common/Tests/Types/Branding/ProductBranding.test.ts
        (
            "OneUptime, OneUptime and OneUptime.",
            "Acme, Acme and Acme.",
        ),
        ("\u{ab}OneUptime\u{bb}", "\u{ab}Acme\u{bb}"),
        (
            "\u{7531} OneUptime \u{63d0}\u{4f9b}",
            "\u{7531} Acme \u{63d0}\u{4f9b}",
        ),
        (
            "Line one\nOneUptime on line two",
            "Line one\nAcme on line two",
        ),
        (
            "Ge OneUptimes support \u{e5}tkomst",
            "Ge Acmes support \u{e5}tkomst",
        ),
    ] {
        assert_eq!(replace_product_name_words(text, "Acme"), renamed, "{text}");
    }
    for kept in [
        "Visit OneUptime.com",
        "Mail hello@OneUptime",
        "OneUptime@example.com",
        "github.com/OneUptime/oneuptime",
        "docs/OneUptime",
        "my-OneUptime",
        "x.OneUptime",
        "an_OneUptime",
        "OneUptime_x",
        "OneUptimeX and XOneUptime",
        "OneUptimes2",
        "Call OneUptimeReplay.identify()",
        "the X-OneUptime-Signature header",
        "OneUptime.png",
        "type @OneUptime in the message box",
        "OneUptimesque",
    ] {
        assert_eq!(replace_product_name_words(kept, "Acme"), kept);
    }
    // The name goes in as it is: no "$&" read as a pattern, no "OneUptime" in it replaced again.
    assert_eq!(
        replace_product_name_words("Sign in to OneUptime", "$& $1 $$"),
        "Sign in to $& $1 $$"
    );
    assert_eq!(
        replace_product_name_words("Sign in to OneUptime", "OneUptime by Acme"),
        "Sign in to OneUptime by Acme"
    );
    // No name to put in its place: the text as it is.
    assert_eq!(
        replace_product_name_words("Use OneUptime", "  "),
        "Use OneUptime"
    );
}

/// `ProductBrandingUtil.sanitize`: what an installation may show of its own branding, and no more.
#[test]
fn a_branding_keeps_only_what_a_page_may_show() {
    use ou_frontend_host::spa::ProductBranding;

    let whole = ProductBranding {
        product_name: Some("Acme".to_string()),
        website_url: Some("https://acme.example".to_string()),
        logo_url: Some("/api/branding/logo?v=1".to_string()),
        dark_logo_url: Some("/api/branding/dark-logo?v=1".to_string()),
        favicon_url: Some("/api/branding/favicon?v=1".to_string()),
        is_logo_email_safe: true,
    };
    assert_eq!(whole.sanitized(), whole);
    let text = |value: &str| Some(value.to_string());
    assert_eq!(
        ProductBranding {
            product_name: text("Acme <script>"),
            website_url: text("javascript:alert(1)"),
            logo_url: text("https://evil.example/logo.png"),
            dark_logo_url: text("//evil.example"),
            favicon_url: text("/fav icon"),
            is_logo_email_safe: true,
        }
        .sanitized(),
        ProductBranding::default(),
        "a logo that is left out is not one an email may carry"
    );

    let name = |value: &str| {
        ProductBranding {
            product_name: text(value),
            ..Default::default()
        }
        .sanitized()
        .product_name
    };
    assert_eq!(name("  Acme \"Cloud\" & Co "), text("Acme \"Cloud\" & Co"));
    assert_eq!(name(&"\u{e9}".repeat(50)), Some("\u{e9}".repeat(50)));
    // An emoji counts as two, as in JavaScript.
    assert_eq!(name(&"\u{1f680}".repeat(25)), Some("\u{1f680}".repeat(25)));
    for refused in [
        "",
        "   ",
        "Acme\nCloud",
        "Acme\u{85}",
        "Acme {{name}}",
        &"a".repeat(51),
        &"\u{1f680}".repeat(26),
    ] {
        assert_eq!(name(refused), None, "{refused:?}");
    }

    let website = |value: &str| {
        ProductBranding {
            website_url: text(value),
            ..Default::default()
        }
        .sanitized()
        .website_url
    };
    assert_eq!(
        website(" HTTPS://acme.example/a?b#c "),
        text("HTTPS://acme.example/a?b#c")
    );
    assert_eq!(
        website("http://localhost:3000"),
        text("http://localhost:3000")
    );
    for refused in [
        "",
        "acme.example",
        "/about",
        "https://",
        "https:///about",
        "https://?q",
        "https://acme.example/a b",
        "ftp://acme.example",
    ] {
        assert_eq!(website(refused), None, "{refused:?}");
    }

    let favicon = |value: &str| {
        ProductBranding {
            favicon_url: text(value),
            ..Default::default()
        }
        .sanitized()
        .favicon_url
    };
    for refused in [
        "",
        " /favicon",
        "favicon",
        "//host/favicon",
        "/\\host/favicon",
    ] {
        assert_eq!(favicon(refused), None, "{refused:?}");
    }
}

/// The feeds of the pages `resolver` finds, the installation's own host `oneuptime.test`.
fn page_feeds(resolver: Arc<dyn FrontendDomainResolver>) -> PageFeeds {
    PageFeeds {
        primary_host: "oneuptime.test".to_string(),
        http_protocol: "https".to_string(),
        branding: Arc::new(DefaultProductBrandingProvider),
        resolver,
        limits: ou_frontend_host::in_process_calendar_limits(),
    }
}

/// A `method` request for the feed at `path`, with `headers`, from 192.0.2.1.
async fn ask(
    feeds: &PageFeeds,
    method: Method,
    headers: &[(&'static str, &str)],
    path: &str,
) -> Result<axum::response::Response, Box<dyn std::error::Error>> {
    let mut sent = HeaderMap::new();
    for &(name, value) in headers {
        sent.insert(name, HeaderValue::from_str(value)?);
    }
    let feed = Feed::at(path).ok_or_else(|| format!("{path} is no feed's address"))?;
    let address = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1));
    Ok(feeds
        .answer(feed, &method, &sent, &path.parse::<Uri>()?, address)
        .await)
}

/// A GET of the feed at `path` on `host`.
async fn get(
    feeds: &PageFeeds,
    host: &str,
    path: &str,
) -> Result<axum::response::Response, Box<dyn std::error::Error>> {
    ask(feeds, Method::GET, &[("host", host)], path).await
}

/// stampDiagnoseScript: `/^SCRIPT_RELEASE=""$/m` on the file read as UTF-8 - a line may end in
/// a "\r" alone, as JavaScript's multiline `^` and `$` take it, and bytes that are no UTF-8 are
/// read as U+FFFD.
#[test]
fn diagnose_sh_is_stamped_where_node_stamps_it() {
    use bytes::Bytes;
    use ou_frontend_host::spa::stamp_diagnose_script;

    assert_eq!(
        stamp_diagnose_script(b"#!/bin/sh\rSCRIPT_RELEASE=\"\"\recho\r", "18.8.0"),
        Bytes::from_static(b"#!/bin/sh\rSCRIPT_RELEASE=\"18.8.0\"\recho\r")
    );
    assert_eq!(
        stamp_diagnose_script(b"# \xff\nSCRIPT_RELEASE=\"\"\n", "18.8.0"),
        Bytes::from("# \u{fffd}\nSCRIPT_RELEASE=\"18.8.0\"\n")
    );
}

/// PrecompressedFiles.getRequestedFile decodes a path with `decodeURIComponent`, and answers
/// nothing for one it cannot decode: a `%` without two hex digits after it, or bytes that are no
/// UTF-8. express.static then fails to decode it too, so no file is sent.
#[test]
fn an_address_decodeuricomponent_cannot_decode_names_no_file() -> TestResult {
    use ou_frontend_host::ingress::resolve_compressible_file;

    let root = tempfile::tempdir()?;
    std::fs::write(root.path().join("100%.js"), b"x")?;
    std::fs::write(root.path().join("caf\u{e9}.js"), b"x")?;

    assert_eq!(resolve_compressible_file(root.path(), "100%.js"), None);
    assert_eq!(resolve_compressible_file(root.path(), "100%2.js"), None);
    assert_eq!(resolve_compressible_file(root.path(), "caf%e9.js"), None);
    assert_eq!(
        resolve_compressible_file(root.path(), "100%25.js"),
        Some(root.path().join("100%.js"))
    );
    assert_eq!(
        resolve_compressible_file(root.path(), "caf%C3%A9.js"),
        Some(root.path().join("caf\u{e9}.js"))
    );
    Ok(())
}

/// Accept-Encoding parameters other than `q` are ignored, a weight that is no finite number is a
/// refusal, and an encoding weighed below `identity` is not taken.
#[test]
fn accept_encoding_weights_follow_node() {
    use ou_frontend_host::ingress::{accepted_encodings, PrecompressedEncoding};

    assert_eq!(
        accepted_encodings(Some("gzip;level=1")),
        vec![PrecompressedEncoding::Gzip]
    );
    assert!(accepted_encodings(Some("gzip;q=1e999")).is_empty());
    assert!(accepted_encodings(Some("gzip;q=NaN")).is_empty());
    assert_eq!(
        accepted_encodings(Some("br;q=0.5, gzip, identity;q=0.8")),
        vec![PrecompressedEncoding::Gzip]
    );
    assert_eq!(
        accepted_encodings(Some("br;q=0.8, gzip;q=0.8, identity;q=0.8")),
        vec![PrecompressedEncoding::Brotli, PrecompressedEncoding::Gzip]
    );
    assert_eq!(PrecompressedEncoding::Gzip.as_str(), "gzip");
    assert_eq!(PrecompressedEncoding::Brotli.as_str(), "br");
}

/// getRequestedFile's refusals: a NUL, and a folder's address.
#[test]
fn a_nul_or_a_folder_names_no_compressible_file() -> TestResult {
    use ou_frontend_host::ingress::resolve_compressible_file;

    let root = tempfile::tempdir()?;
    assert_eq!(resolve_compressible_file(root.path(), "app%00.js"), None);
    assert_eq!(resolve_compressible_file(root.path(), "app.js/"), None);
    assert_eq!(resolve_compressible_file(root.path(), "app.js\\"), None);
    assert_eq!(resolve_compressible_file(root.path(), "/.js"), None);
    Ok(())
}

/// Each extension's Content-Type, as Express's mime@1 gives it.
#[test]
fn every_extension_has_expresss_content_type() {
    use ou_frontend_host::ingress::content_type_for_path;
    use std::path::Path;

    for (file, content_type) in [
        ("app.js", "application/javascript; charset=utf-8"),
        ("app.MJS", "application/javascript; charset=utf-8"),
        ("app.css", "text/css; charset=utf-8"),
        ("data.json", "application/json; charset=utf-8"),
        ("app.js.map", "application/json; charset=utf-8"),
        ("logo.svg", "image/svg+xml"),
        ("module.wasm", "application/wasm"),
        ("index.html", "text/html; charset=utf-8"),
        ("index.htm", "text/html; charset=utf-8"),
        ("robots.txt", "text/plain; charset=utf-8"),
        ("logo.png", "image/png"),
        ("photo.jpg", "image/jpeg"),
        ("photo.jpeg", "image/jpeg"),
        ("anim.gif", "image/gif"),
        ("photo.webp", "image/webp"),
        ("favicon.ico", "image/x-icon"),
        ("font.woff2", "font/woff2"),
        ("font.woff", "font/woff"),
        ("font.ttf", "font/ttf"),
        ("font.otf", "font/otf"),
        ("archive.tar", "application/octet-stream"),
        ("LICENSE", "application/octet-stream"),
    ] {
        assert_eq!(
            content_type_for_path(Path::new(file)),
            content_type,
            "{file}"
        );
    }
}

/// What PrecompressedFiles.sendFile takes beside a file: only a regular file at least as new as
/// it. A folder is no file to send, and a Cache-Control that cannot be a header goes without.
#[tokio::test]
async fn only_a_fresh_sibling_file_is_sent_in_a_files_place() -> TestResult {
    use ou_frontend_host::ingress::serve_precompressed_file;
    use std::time::{Duration, SystemTime};

    let dir = tempfile::tempdir()?;
    let cache_control = "public, max-age=0, must-revalidate";
    std::fs::create_dir(dir.path().join("folder.js"))?;
    assert!(serve_precompressed_file(dir.path(), "folder.js", Some("br"), cache_control).is_none());

    // A .br older than its file, and a folder named as its .gz: the file is sent as it is.
    std::fs::write(dir.path().join("stale.js"), b"console.log(1)")?;
    std::fs::write(dir.path().join("stale.js.br"), b"old brotli")?;
    std::fs::File::options()
        .write(true)
        .open(dir.path().join("stale.js.br"))?
        .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000))?;
    std::fs::create_dir(dir.path().join("stale.js.gz"))?;
    let stale = serve_precompressed_file(dir.path(), "stale.js", Some("br, gzip"), cache_control)
        .ok_or("stale.js")?;
    assert_eq!(header_of(&stale, "content-encoding"), None);
    assert_eq!(header_of(&stale, "vary"), None);
    assert_eq!(body_text(stale).await?, "console.log(1)");

    // A fresh .gz, for a browser that takes gzip.
    std::fs::write(dir.path().join("only-gz.js"), b"console.log(2)")?;
    std::fs::write(dir.path().join("only-gz.js.gz"), b"gzip bytes")?;
    let gzipped = serve_precompressed_file(dir.path(), "only-gz.js", Some("gzip"), "bad\nvalue")
        .ok_or("only-gz.js")?;
    assert_eq!(
        header_of(&gzipped, "content-encoding").as_deref(),
        Some("gzip")
    );
    assert_eq!(
        header_of(&gzipped, "vary").as_deref(),
        Some("Accept-Encoding")
    );
    assert_eq!(header_of(&gzipped, "cache-control"), None);
    assert_eq!(body_text(gzipped).await?, "gzip bytes");
    Ok(())
}

/// The build's manifest, as BrandedManifest.ts receives it.
fn base_manifest() -> serde_json::Value {
    serde_json::json!({
        "name": "OneUptime",
        "short_name": "OneUptime",
        "description": "OneUptime monitors",
        "icons": [{ "src": "/icon.png" }],
        "screenshots": [{ "src": "/shot.png" }],
        "iarc_rating_id": "rating",
        "scope_extensions": [{ "origin": "https://oneuptime.com" }],
        "shortcuts": [
            {
                "name": "OneUptime Incidents",
                "short_name": "Incidents",
                "description": "OneUptime incidents",
                "url": "/dashboard/incidents"
            },
            "not-an-object",
            { "name": 5, "url": "/dashboard/monitors" }
        ]
    })
}

/// getBrandedDashboardManifest: a favicon alone brands the icons, a name alone the names; an
/// installation that changed neither serves the build's manifest.
#[test]
fn the_manifest_is_branded_as_node_brands_it() -> TestResult {
    use ou_frontend_host::spa::{apply_product_branding_to_manifest, ProductBranding};
    use serde_json::json;

    let manifest = base_manifest();
    let favicon = "/image/favicon/acme.png";

    let favicon_only = ProductBranding {
        favicon_url: Some(favicon.to_string()),
        ..Default::default()
    };
    assert!(favicon_only.is_customized() && !favicon_only.is_renamed());
    let branded =
        apply_product_branding_to_manifest(&manifest, Some(&favicon_only)).ok_or("favicon")?;
    assert_eq!(
        branded,
        json!({
            "name": "OneUptime",
            "short_name": "OneUptime",
            "description": "OneUptime monitors",
            "icons": [{ "src": favicon, "sizes": "any", "purpose": "any" }],
            "iarc_rating_id": "rating",
            "scope_extensions": [{ "origin": "https://oneuptime.com" }],
            "shortcuts": [
                {
                    "name": "OneUptime Incidents",
                    "short_name": "Incidents",
                    "description": "OneUptime incidents",
                    "url": "/dashboard/incidents",
                    "icons": [{ "src": favicon, "sizes": "any" }]
                },
                "not-an-object",
                {
                    "name": 5,
                    "url": "/dashboard/monitors",
                    "icons": [{ "src": favicon, "sizes": "any" }]
                }
            ]
        })
    );

    let renamed = ProductBranding {
        product_name: Some(" Acme ".to_string()),
        ..Default::default()
    };
    let branded = apply_product_branding_to_manifest(&manifest, Some(&renamed)).ok_or("renamed")?;
    assert_eq!(
        branded,
        json!({
            "name": "Acme",
            "short_name": "Acme",
            "description": "Acme monitors",
            "icons": [{ "src": "/icon.png" }],
            "shortcuts": [
                {
                    "name": "Acme Incidents",
                    "short_name": "Incidents",
                    "description": "Acme incidents",
                    "url": "/dashboard/incidents"
                },
                "not-an-object",
                { "name": 5, "url": "/dashboard/monitors" }
            ]
        })
    );

    for unbranded in [
        ProductBranding::default(),
        ProductBranding {
            product_name: Some("OneUptime".to_string()),
            favicon_url: Some("  ".to_string()),
            ..Default::default()
        },
    ] {
        assert!(!unbranded.is_customized());
        assert_eq!(
            apply_product_branding_to_manifest(&manifest, Some(&unbranded)),
            None
        );
    }
    Ok(())
}

/// A resolver that knows no pages and says nothing of accounts or admins.
#[derive(Debug)]
struct KnowsNoPages;

#[async_trait::async_trait]
impl ou_frontend_host::spa::FrontendDomainResolver for KnowsNoPages {
    async fn resolve_custom_domain(
        &self,
        _raw_host: &str,
    ) -> Option<ou_frontend_host::spa::CustomDomainKind> {
        None
    }

    async fn resolve_status_page(
        &self,
        _id_or_host: &str,
        _is_preview_path: bool,
    ) -> Option<ou_frontend_host::spa::StatusPageDocumentMeta> {
        None
    }

    async fn resolve_public_dashboard(
        &self,
        _id_or_host: &str,
        _is_preview_path: bool,
    ) -> Option<ou_frontend_host::spa::PublicDashboardDocumentMeta> {
        None
    }
}

/// A feed or llms.txt without its page is a 404. A resolver that reads no forms or domains
/// names no form and serves no page's own code.
#[tokio::test]
async fn feeds_without_page_data_are_not_found() -> TestResult {
    let feeds = page_feeds(Arc::new(KnowsNoPages));
    let id = "5f3c3b2a-1d4e-4f6a-8b7c-9d0e1f2a3b4c";
    for (host, path) in [
        ("status.acme.test", "/rss".to_string()),
        ("status.acme.test", "/maintenance.ics".to_string()),
        ("status.acme.test", "/llms.txt".to_string()),
        ("oneuptime.test", format!("/public-dashboard/{id}/llms.txt")),
    ] {
        let answer = get(&feeds, host, &path).await?;
        assert_eq!(answer.status(), StatusCode::NOT_FOUND, "{host}{path}");
    }
    assert_eq!(
        KnowsNoPages
            .form_name_on_custom_domain("form.acme.test", Some("192.0.2.1"))
            .await,
        None
    );
    assert!(
        !KnowsNoPages
            .can_serve_status_page_customizations("status.acme.test", id)
            .await
    );
    Ok(())
}

/// A status page's RSS feed and its maintenance calendar are each counted per page and address,
/// with the on-call calendars' limits (`rssFeedRateLimit`, `StatusPageMaintenanceCalendarFeed`):
/// 60 requests a minute, then 429 with when to come back, and in the next minute 60 more.
async fn a_pages_feeds_are_counted_per_page_and_address(store: Store) -> TestResult {
    let Some(mut pages) = Pages::new(store).await? else {
        return Ok(());
    };
    let acme = pages
        .status_page(Page::titled("acme status", "How acme is doing"))
        .await?;
    pages.status_page_domain(&acme, "status.acme.test").await?;
    let other = pages
        .status_page(Page::titled("other status", "How other is doing"))
        .await?;
    // 20 seconds before the minute is over.
    let clock = Arc::new(ManualClock::new(1_750_000_000_000));
    let feeds = PageFeeds {
        limits: OnCallCalendarFeedRateLimit::new(
            Arc::new(InMemoryRateLimitStore::with_clock(clock.clone())),
            OnCallCalendarFeedRateLimitConfig::default(),
        ),
        ..page_feeds(pages.resolver().await?)
    };

    for feed in ["/rss", "/maintenance.ics"] {
        for request in 1..=60 {
            let answer = get(&feeds, "status.acme.test", feed).await?;
            assert_eq!(answer.status(), StatusCode::OK, "{feed}: request {request}");
        }
        let refused = get(&feeds, "status.acme.test", feed).await?;
        assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS, "{feed}");
        assert_eq!(
            header_of(&refused, "retry-after").as_deref(),
            Some("20"),
            "{feed}"
        );
        let another_page = format!("/status-page/{other}{feed}");
        let elsewhere = get(&feeds, "oneuptime.test", &another_page).await?;
        assert_eq!(elsewhere.status(), StatusCode::OK, "{feed}");
    }
    clock.advance_ms(20_000);
    for feed in ["/rss", "/maintenance.ics"] {
        let answer = get(&feeds, "status.acme.test", feed).await?;
        assert_eq!(answer.status(), StatusCode::OK, "{feed}");
    }
    Ok(())
}

/// The status page's feeds and llms.txt: on its own domain at the root, under /status-page/<id>
/// and /public-dashboard/<id>, and a 404 for a page that is gone or answers nobody.
async fn feeds_and_llms_txt_answer_only_for_a_page_that_answers(store: Store) -> TestResult {
    let Some(mut pages) = Pages::new(store).await? else {
        return Ok(());
    };
    let acme = pages
        .status_page(Page::titled("acme status", "How acme is doing"))
        .await?;
    pages.status_page_domain(&acme, "status.acme.test").await?;
    let mixed = pages
        .status_page(Page::titled("SP-Mixed status", "How SP-Mixed is doing"))
        .await?;
    let archived = pages
        .status_page(Page {
            archived: true,
            ..Page::titled("archived status", "How archived is doing")
        })
        .await?;
    let private = pages
        .dashboard(Dashboard {
            public: false,
            ..Dashboard::titled("Private", "Shared with its project only")
        })
        .await?;
    pages.form_domain("form.acme.test", "Contact").await?;
    let feeds = page_feeds(pages.resolver().await?);

    let rss = get(&feeds, "status.acme.test", "/rss").await?;
    assert_eq!(rss.status(), StatusCode::OK);
    assert_eq!(
        header_of(&rss, "content-type").as_deref(),
        Some("application/rss+xml; charset=utf-8")
    );
    let ics = get(&feeds, "status.acme.test", "/maintenance.ics").await?;
    assert_eq!(ics.status(), StatusCode::OK);
    assert_eq!(
        header_of(&ics, "content-type").as_deref(),
        Some("text/calendar; charset=utf-8")
    );
    // An id is found in whatever case it is written.
    let mixed_case = format!("/status-page/{}/llms.txt", mixed.to_uppercase());
    let mixed = get(&feeds, "oneuptime.test", &mixed_case).await?;
    assert_eq!(mixed.status(), StatusCode::OK);
    assert!(body_text(mixed).await?.starts_with("# SP-Mixed status"));

    for (host, path) in [
        ("oneuptime.test", "/status-page/unknown/rss".to_string()),
        ("oneuptime.test", format!("/status-page/{archived}/rss")),
        (
            "oneuptime.test",
            "/status-page/unknown/maintenance.ics".to_string(),
        ),
        (
            "oneuptime.test",
            format!("/status-page/{archived}/maintenance.ics"),
        ),
        (
            "oneuptime.test",
            "/status-page/unknown/llms.txt".to_string(),
        ),
        (
            "oneuptime.test",
            format!("/status-page/{archived}/llms.txt"),
        ),
        (
            "oneuptime.test",
            "/public-dashboard/unknown/llms.txt".to_string(),
        ),
        (
            "oneuptime.test",
            format!("/public-dashboard/{private}/llms.txt"),
        ),
        ("form.acme.test", "/llms.txt".to_string()),
    ] {
        let answer = get(&feeds, host, &path).await?;
        assert_eq!(answer.status(), StatusCode::NOT_FOUND, "{host}{path}");
        assert_eq!(
            header_of(&answer, "content-type").as_deref(),
            Some("text/plain; charset=utf-8"),
            "{host}{path}"
        );
        assert_eq!(
            header_of(&answer, "x-robots-tag").as_deref(),
            Some("noindex, nofollow"),
            "{host}{path}"
        );
    }
    Ok(())
}

/// A page's feeds are those of the host asked for, its port aside (`req.hostname`); a form is
/// found by its domain, and a page's own code is served on its own domain alone.
async fn a_domains_feeds_and_form_are_told_by_the_host_asked_for(store: Store) -> TestResult {
    let Some(mut pages) = Pages::new(store).await? else {
        return Ok(());
    };
    let page = pages
        .status_page(Page::titled("Acme Status", "All systems operational"))
        .await?;
    pages.status_page_domain(&page, "status.acme.test").await?;
    pages
        .form_domain("form.acme.test", "Report an Issue")
        .await?;
    let resolver = pages.resolver().await?;
    let feeds = page_feeds(Arc::clone(&resolver));

    let rss = get(&feeds, "status.acme.test:8443", "/rss").await?;
    assert_eq!(rss.status(), StatusCode::OK);
    assert!(body_text(rss)
        .await?
        .contains("<title>Acme Status Updates</title>"));
    let ics = get(&feeds, "status.acme.test:8443", "/maintenance.ics").await?;
    assert_eq!(ics.status(), StatusCode::OK);
    assert_eq!(
        resolver
            .form_name_on_custom_domain("form.acme.test", Some("192.0.2.1"))
            .await
            .as_deref(),
        Some("Report an Issue")
    );
    assert!(
        resolver
            .can_serve_status_page_customizations("status.acme.test", &page)
            .await
    );
    assert!(
        !resolver
            .can_serve_status_page_customizations("form.acme.test", &page)
            .await
    );
    Ok(())
}

/// Install scripts read from the image or handed in, each stamped where it is diagnose.sh, and
/// the scripts' 404 for an address that names no script.
#[tokio::test]
async fn install_scripts_are_served_as_node_serves_them() -> TestResult {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use bytes::Bytes;
    use http_body_util::BodyExt;
    use ou_frontend_host::spa::InstallScriptHost;
    use std::collections::HashMap;
    use tower::ServiceExt;

    let root = tempfile::tempdir()?;
    let cli = root.path().join("Install/CLI");
    std::fs::create_dir_all(&cli)?;
    std::fs::write(cli.join("install.sh"), b"#!/bin/sh\necho cli\n")?;
    let public = root.path().join("HelmChart/Public");
    std::fs::create_dir_all(&public)?;
    std::fs::write(public.join("diagnose.sh"), b"SCRIPT_RELEASE=\"\"\n")?;
    let from_image = InstallScriptHost::load_from_root(root.path(), "unknown").into_router();
    let cli_script = from_image
        .clone()
        .oneshot(Request::builder().uri("/install/cli").body(Body::empty())?)
        .await?;
    assert_eq!(cli_script.status(), StatusCode::OK);
    // No release to name: no X-OneUptime-Version.
    assert_eq!(header_of(&cli_script, "x-oneuptime-version"), None);
    assert_eq!(
        header_of(&cli_script, "content-disposition").as_deref(),
        Some(r#"inline; filename="install.sh""#)
    );
    assert_eq!(
        cli_script.into_body().collect().await?.to_bytes(),
        Bytes::from_static(b"#!/bin/sh\necho cli\n")
    );

    // No release to stamp diagnose.sh with: it is served as the image has it.
    let unstamped = from_image
        .clone()
        .oneshot(
            Request::builder()
                .uri("/install/diagnose")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(body_text(unstamped).await?, "SCRIPT_RELEASE=\"\"\n");

    for uri in [
        "/install/no-such-agent",
        "/install/kubernetes-agent",
        "/install/no-such-agent/install.sh",
    ] {
        let answer = from_image
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty())?)
            .await?;
        assert_eq!(answer.status(), StatusCode::NOT_FOUND, "{uri}");
        assert!(body_text(answer)
            .await?
            .starts_with("Not found. These install scripts are served here:"));
    }

    let mut handed_in = HashMap::new();
    handed_in.insert(
        "diagnose/diagnose.sh".to_string(),
        Bytes::from_static(b"#!/bin/sh\nSCRIPT_RELEASE=\"\"\n"),
    );
    handed_in.insert(
        "cli/install.sh".to_string(),
        Bytes::from_static(b"SCRIPT_RELEASE=\"\"\n"),
    );
    let in_memory = InstallScriptHost::from_in_memory("18.8.0\u{1}", handed_in).into_router();
    let cli_script = in_memory
        .clone()
        .oneshot(Request::builder().uri("/install/cli").body(Body::empty())?)
        .await?;
    assert_eq!(body_text(cli_script).await?, "SCRIPT_RELEASE=\"\"\n");
    let diagnose = in_memory
        .oneshot(
            Request::builder()
                .uri("/install/diagnose")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(diagnose.status(), StatusCode::OK);
    // A release that cannot be a header value goes without the header - and is no plain version
    // token, so the script is not stamped with it.
    assert_eq!(header_of(&diagnose, "x-oneuptime-version"), None);
    assert_eq!(
        body_text(diagnose).await?,
        "#!/bin/sh\nSCRIPT_RELEASE=\"\"\n"
    );

    let mut stamped = HashMap::new();
    stamped.insert(
        "diagnose/diagnose.sh".to_string(),
        Bytes::from_static(b"#!/bin/sh\nSCRIPT_RELEASE=\"\"\n"),
    );
    let stamped = InstallScriptHost::from_in_memory("18.8.0", stamped).into_router();
    let diagnose = stamped
        .oneshot(
            Request::builder()
                .uri("/install/diagnose")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(
        header_of(&diagnose, "x-oneuptime-version").as_deref(),
        Some("18.8.0")
    );
    assert_eq!(
        body_text(diagnose).await?,
        "#!/bin/sh\nSCRIPT_RELEASE=\"18.8.0\"\n"
    );
    Ok(())
}

/// `/^SCRIPT_RELEASE=""$/m`: only a whole line, only the first, its line end kept; nothing
/// without such a line or a plain version token.
#[test]
fn diagnose_sh_is_stamped_only_on_its_release_line() {
    use bytes::Bytes;
    use ou_frontend_host::spa::stamp_diagnose_script;

    for (script, stamped) in [
        (
            "SCRIPT_RELEASE=\"\"\r\necho\r\n",
            "SCRIPT_RELEASE=\"18.8.0\"\r\necho\r\n",
        ),
        ("echo\nSCRIPT_RELEASE=\"\"", "echo\nSCRIPT_RELEASE=\"18.8.0\""),
        (
            "SCRIPT_RELEASE=\"\"\u{2028}echo",
            "SCRIPT_RELEASE=\"18.8.0\"\u{2028}echo",
        ),
        (
            "SCRIPT_RELEASE=\"\" # set at release\nSCRIPT_RELEASE=\"\"\nSCRIPT_RELEASE=\"\"\n",
            "SCRIPT_RELEASE=\"\" # set at release\nSCRIPT_RELEASE=\"18.8.0\"\nSCRIPT_RELEASE=\"\"\n",
        ),
    ] {
        assert_eq!(
            stamp_diagnose_script(script.as_bytes(), " 18.8.0 "),
            Bytes::from(stamped),
            "{script}"
        );
    }
    for (script, version) in [
        ("#!/bin/sh\necho no release line\n", "18.8.0"),
        ("  SCRIPT_RELEASE=\"\"\n", "18.8.0"),
        ("SCRIPT_RELEASE=\"\"\n", "unknown"),
        ("SCRIPT_RELEASE=\"\"\n", ""),
        ("SCRIPT_RELEASE=\"\"\n", "18.8.0; rm -rf /"),
        ("SCRIPT_RELEASE=\"\"\n", "-18.8.0"),
    ] {
        assert_eq!(
            stamp_diagnose_script(script.as_bytes(), version),
            Bytes::from(script),
            "{script} {version}"
        );
    }
}

#[tokio::test]
async fn a_static_file_is_sent_whole_or_in_the_range_asked_for() -> TestResult {
    let dir = tempfile::tempdir()?;
    let js_path = dir.path().join("app.js");
    std::fs::write(&js_path, b"0123456789abcdef")?;
    std::fs::write(dir.path().join("app.js.gz"), b"fake-gz")?;
    std::fs::create_dir(dir.path().join("subdir"))?;

    // Directory is not served as a file.
    assert!(serve_static_file_with_headers(
        dir.path(),
        "/subdir",
        &HeaderMap::new(),
        "public, max-age=60",
        None
    )
    .is_none());

    // Initial GET to obtain ETag and Last-Modified.
    let base = serve_static_file_with_headers(
        dir.path(),
        "/app.js",
        &HeaderMap::new(),
        "public, max-age=60",
        None,
    )
    .ok_or("base static")?;
    assert_eq!(base.status(), StatusCode::OK);
    let etag = header_of(&base, "etag").ok_or("etag")?;
    let last_mod = header_of(&base, "last-modified").ok_or("last-modified")?;

    // Cache-Control: no-cache bypasses 304 Not Modified.
    let mut no_cache = HeaderMap::new();
    no_cache.insert(header::IF_NONE_MATCH, HeaderValue::from_str(&etag)?);
    no_cache.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    let fresh = serve_static_file_with_headers(
        dir.path(),
        "/app.js",
        &no_cache,
        "public, max-age=60",
        None,
    )
    .ok_or("no-cache response")?;
    assert_eq!(fresh.status(), StatusCode::OK);

    // Valid single ranges (bounded, open-ended, suffix) on compressible file with sibling .gz.
    for (range, expected_body) in [
        ("bytes=0-3", "0123"),
        ("bytes=12-", "cdef"),
        ("bytes=-4", "cdef"),
    ] {
        let mut h = HeaderMap::new();
        h.insert(header::RANGE, HeaderValue::from_str(range)?);
        let resp =
            serve_static_file_with_headers(dir.path(), "/app.js", &h, "public, max-age=60", None)
                .ok_or(range)?;
        assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT, "{range}");
        assert_eq!(
            header_of(&resp, "vary").as_deref(),
            Some("Accept-Encoding"),
            "{range}"
        );
        assert_eq!(body_text(resp).await?, expected_body, "{range}");
    }

    // Unsatisfiable ranges -> 416 Range Not Satisfiable.
    for bad in ["bytes=-0", "bytes=999-", "bytes=8-4", "bytes=999-1000"] {
        let mut h = HeaderMap::new();
        h.insert(header::RANGE, HeaderValue::from_str(bad)?);
        let resp =
            serve_static_file_with_headers(dir.path(), "/app.js", &h, "public, max-age=60", None)
                .ok_or(bad)?;
        assert_eq!(resp.status(), StatusCode::RANGE_NOT_SATISFIABLE, "{bad}");
    }

    // Ignored / malformed Range specs fall back to full 200 OK.
    for ignored in [
        "items=0-1",
        "bytes=",
        "bytes=0-1,2-3",
        "bytes=nodash",
        "bytes=-",
        "bytes=-xyz",
        "bytes=xyz-1",
        "bytes=0-xyz",
    ] {
        let mut h = HeaderMap::new();
        h.insert(header::RANGE, HeaderValue::from_str(ignored)?);
        let resp =
            serve_static_file_with_headers(dir.path(), "/app.js", &h, "public, max-age=60", None)
                .ok_or(ignored)?;
        assert_eq!(resp.status(), StatusCode::OK, "{ignored}");
    }

    // If-Range empty, weak ETag, matching HTTP-date, and mismatched HTTP-date.
    for (if_range, expect_status) in [
        ("", StatusCode::OK),
        (&format!("W/{etag}"), StatusCode::OK),
        (&etag, StatusCode::PARTIAL_CONTENT),
        (&last_mod, StatusCode::PARTIAL_CONTENT),
        ("Mon, 01 Jan 1990 00:00:00 GMT", StatusCode::OK),
    ] {
        let mut h = HeaderMap::new();
        h.insert(header::RANGE, HeaderValue::from_static("bytes=0-3"));
        h.insert(header::IF_RANGE, HeaderValue::from_str(if_range)?);
        let resp =
            serve_static_file_with_headers(dir.path(), "/app.js", &h, "public, max-age=60", None)
                .ok_or(if_range)?;
        assert_eq!(resp.status(), expect_status, "{if_range}");
    }
    Ok(())
}

/// The scheme of a feed's links is the proxy's, else `HTTP_PROTOCOL`; its host is the one asked
/// for, else the installation's own. `HEAD` is answered without the body.
#[tokio::test]
async fn a_feeds_links_take_the_scheme_and_host_asked_for() -> TestResult {
    let mut resolver = InMemoryFrontendResolver::default();
    for id in ["", "sp-1"] {
        let host = format!("page{id}.example.test");
        resolver.rss_feeds.insert(
            host.clone(),
            StatusPageRssFeedData {
                status_page_id: id.to_string(),
                title: "Example".to_string(),
                description: "How it is doing".to_string(),
                is_open_to_everyone: true,
                last_build_date: Some(chrono::Utc::now()),
                ..Default::default()
            },
        );
        resolver.maintenance_calendars.insert(
            host.clone(),
            StatusPageMaintenanceFeedData {
                status_page_id: id.to_string(),
                page_title: "Example".to_string(),
                is_open_to_everyone: true,
                has_read_access: Some(true),
                shows_maintenance: true,
                events: Vec::new(),
                empty_reason: None,
                is_truncated: false,
                last_modified: Some(chrono::Utc::now()),
            },
        );
        resolver.status_pages.insert(
            host,
            StatusPageDocumentMeta {
                id: id.to_string(),
                title: "Example".to_string(),
                is_open_to_everyone: true,
                ..Default::default()
            },
        );
    }
    resolver.custom_domains.insert(
        "private.example.test".to_string(),
        CustomDomainKind::StatusPage {
            status_page_id: "sp-private".to_string(),
        },
    );
    resolver.status_pages.insert(
        "private.example.test".to_string(),
        StatusPageDocumentMeta {
            id: "sp-private".to_string(),
            title: "Private Secret Status".to_string(),
            is_open_to_everyone: false,
            ..Default::default()
        },
    );
    resolver.custom_domains.insert(
        "dash.example.test".to_string(),
        CustomDomainKind::DashboardDomain {
            dashboard_id: String::new(),
        },
    );
    resolver.public_dashboards.insert(
        "dash.example.test".to_string(),
        PublicDashboardDocumentMeta {
            title: "Example".to_string(),
            is_open_to_everyone: true,
            ..Default::default()
        },
    );
    resolver.custom_domains.insert(
        "locked-dash.example.test".to_string(),
        CustomDomainKind::DashboardDomain {
            dashboard_id: "dash-locked".to_string(),
        },
    );
    resolver.public_dashboards.insert(
        "locked-dash.example.test".to_string(),
        PublicDashboardDocumentMeta {
            id: "dash-locked".to_string(),
            title: "Restricted Dashboard".to_string(),
            is_open_to_everyone: false,
            ..Default::default()
        },
    );
    let feeds = page_feeds(Arc::new(resolver));

    for host in ["page.example.test", "pagesp-1.example.test"] {
        for path in ["/rss", "/maintenance.ics", "/llms.txt"] {
            for (forwarded, scheme) in [
                (Some("https, http"), "https"),
                (Some("http"), "http"),
                (None, "https"),
            ] {
                let mut headers = vec![("host", host)];
                headers.extend(forwarded.map(|scheme| ("x-forwarded-proto", scheme)));
                let answer = ask(&feeds, Method::GET, &headers, path).await?;
                assert_eq!(answer.status(), StatusCode::OK, "{host}{path}");
                let body = body_text(answer).await?;
                if path != "/maintenance.ics" {
                    assert!(
                        body.contains(&format!("{scheme}://{host}")),
                        "{host}{path} {forwarded:?}: {body}"
                    );
                }
            }
            let head = ask(&feeds, Method::HEAD, &[("host", host)], path).await?;
            assert_eq!(head.status(), StatusCode::OK, "{host}{path}");
            assert!(header_of(&head, "content-type").is_some(), "{host}{path}");
            assert_eq!(body_text(head).await?, "", "{host}{path}");
        }
    }
    let dashboard = get(&feeds, "dash.example.test", "/llms.txt").await?;
    assert_eq!(dashboard.status(), StatusCode::OK);
    assert!(body_text(dashboard)
        .await?
        .contains("https://dash.example.test"));

    // Private status pages and restricted dashboards must not leak metadata over /llms.txt.
    let private_llms = get(&feeds, "private.example.test", "/llms.txt").await?;
    assert_eq!(private_llms.status(), StatusCode::NOT_FOUND);
    let locked_dash_llms = get(&feeds, "locked-dash.example.test", "/llms.txt").await?;
    assert_eq!(locked_dash_llms.status(), StatusCode::NOT_FOUND);

    // A request that names no host is at the installation's own, where no page is.
    for path in ["/rss", "/maintenance.ics", "/llms.txt"] {
        let nobodys = ask(&feeds, Method::GET, &[], path).await?;
        assert_eq!(nobodys.status(), StatusCode::NOT_FOUND, "{path}");
    }
    let under_its_link = ask(
        &feeds,
        Method::GET,
        &[],
        "/status-page/page.example.test/rss",
    )
    .await?;
    assert_eq!(under_its_link.status(), StatusCode::OK);
    assert!(body_text(under_its_link)
        .await?
        .contains("https://oneuptime.test/status-page/"));
    Ok(())
}

/// A stylesheet's class names (`readFrontendTailwindClasses`): escaped quotes, an unclosed
/// comment, vendor at-rules, attribute escapes, a number that is no name, a trailing backslash.
#[test]
fn class_names_are_read_from_any_stylesheet() {
    let css = r#"
        /* comment */
        @-webkit-keyframes spin { from { opacity: 0; } to { opacity: 1; } }
        @font-face { font-family: "Inter\"Sans"; src: url('/a.woff2'); }
        @media screen { .in-media { color: green; } }
        @-invalid { .keep-invalid { color: red; } }
        .str-before "quoted\"str" [data-attr="a\"b" data-esc=\]] .my-card, .5, .\32 xl\:p-4, \a .after-esc { color: blue; }
        /* unclosed comment
    "#;
    let classes = read_stylesheet_classes(css);
    assert!(classes.contains("my-card"), "{classes:?}");
    assert!(classes.contains("2xl:p-4"), "{classes:?}");
    assert!(classes.contains("after-esc"), "{classes:?}");
    assert!(!classes.contains("5"), "{classes:?}");
    assert!(read_stylesheet_classes(".trail\\ {}").contains("trail\u{FFFD}"));
}
