//! Pins `ou_frontend_host::ingress` and `ou_frontend_host::spa` to what they port: nginx's
//! ingress (packages/Nginx/default.conf.template, nginx.conf, packages/Nginx/Tests) and the
//! App's frontend host (packages/App/FeatureSet/Frontend, packages/App/FeatureSet/Install).

use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode, Uri};
use ou_frontend_host::ingress::serve_static_file_with_headers;
use ou_frontend_host::public_pages::read_stylesheet_classes;
use ou_frontend_host::spa::{
    FrontendDomainResolver, InMemoryFrontendResolver, NOT_A_MASTER_ADMIN_MESSAGE,
};
use ou_frontend_host::testing::{Dashboard, Page, Pages, Store};
use serde_json::{json, Value};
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
    a_public_dashboard_answering_nobody_is_kept_out_of_search_results,
    the_admin_page_is_refused_to_anyone_signed_in_who_is_not_a_master_admin,
    feeds_and_llms_txt_answer_only_for_a_page_that_answers,
    a_custom_domain_serves_only_its_own_pages,
    a_maintenance_calendar_is_counted_per_page_and_address,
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

/// The status-page servers keep a custom domain's bare `/assets/` files a year, as they keep
/// its bare `/dist/` chunks: `^(/(accounts|public-dashboard|status-page))?/assets/(js/tailwind-[0-9.]+\.js|fonts/.+\.woff2)$`
/// (and FrontendStaticFiles.ts's `IMMUTABLE_VERSIONED_ASSET_PATTERN`).
#[test]
fn a_custom_domains_bare_assets_are_kept_like_its_bare_dist() {
    use ou_frontend_host::ingress::static_asset_cache_key;

    for (path, key) in [
        (
            "/assets/js/tailwind-3.4.5.js",
            "status.acme.test:/assets/js/tailwind-3.4.5.js",
        ),
        (
            "/assets/fonts/inter/inter-latin.woff2",
            "status.acme.test:/assets/fonts/inter/inter-latin.woff2",
        ),
        (
            "/dist/Index-ABCDEF12.js",
            "status.acme.test:/dist/Index-ABCDEF12.js",
        ),
    ] {
        assert_eq!(
            static_asset_cache_key("Status.Acme.Test:443", path).as_deref(),
            Some(key)
        );
    }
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

/// A status page the in-memory resolver knows by `id`.
fn status_page(id: &str) -> ou_frontend_host::spa::StatusPageDocumentMeta {
    ou_frontend_host::spa::StatusPageDocumentMeta {
        id: id.to_string(),
        title: format!("{id} status"),
        description: format!("How {id} is doing"),
        allow_search_engine_indexing: true,
        theme: "light".to_string(),
        visual_theme: "modern".to_string(),
        lang: "en".to_string(),
        dir: "ltr".to_string(),
        ..Default::default()
    }
}

/// The SPA host's config, its primary host `oneuptime.test`.
fn primary_config() -> ou_frontend_host::spa::SpaHostConfig {
    ou_frontend_host::spa::SpaHostConfig {
        primary_host: "oneuptime.test".to_string(),
        ..Default::default()
    }
}

/// The SPA host of `config`, its pages found by `resolver`, branded by `branding`.
fn spa_host(
    config: ou_frontend_host::spa::SpaHostConfig,
    resolver: Arc<dyn FrontendDomainResolver>,
    branding: Option<ou_frontend_host::spa::ProductBranding>,
) -> ou_frontend_host::spa::SpaHostState {
    ou_frontend_host::spa::SpaHostState {
        config: Arc::new(config),
        branding: Arc::new(ou_frontend_host::spa::StaticProductBrandingProvider(
            branding,
        )),
        resolver,
        rss_limiter: Arc::new(ou_frontend_host::ingress::EdgeRateLimiter::default()),
        calendar_limits: ou_frontend_host::in_process_calendar_limits(),
    }
}

/// A GET of `uri` on `host`, with `extra` headers, from 192.0.2.1.
async fn get(
    host: &ou_frontend_host::spa::SpaHostState,
    on: &str,
    uri: &str,
    extra: &[(&'static str, &str)],
) -> Result<axum::response::Response, Box<dyn std::error::Error>> {
    use axum::http::{header, HeaderMap, HeaderValue, Uri};
    use std::net::{IpAddr, Ipv4Addr};

    let mut headers = HeaderMap::new();
    headers.insert(header::HOST, HeaderValue::from_str(on)?);
    for &(name, value) in extra {
        headers.insert(name, HeaderValue::from_str(value)?);
    }
    Ok(host
        .handle_request(
            &headers,
            &uri.parse::<Uri>()?,
            IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)),
        )
        .await)
}

/// What a page carries in a `<script>` - the frontend's environment, its status page's
/// bootstrap - is JSON escaped as Common/Utils/InlineScriptJson.ts escapes it: a value's
/// `</script>` or `<!--` can end or hide nothing of the page.
#[tokio::test]
async fn json_in_a_pages_script_is_escaped_as_node_escapes_it() -> TestResult {
    use ou_frontend_host::spa::InMemoryFrontendResolver;

    let mut config = primary_config();
    config.public_env.insert(
        "STATUS_PAGE_CNAME_RECORD".to_string(),
        "</script><script>alert(1)</script> & <!-- \u{2028}\u{2029}".to_string(),
    );
    // A value no page's row can hold (`normalizeStatusPageHost` refuses it): in memory only.
    let mut resolver = InMemoryFrontendResolver::default();
    let mut page = status_page("sp-1");
    page.bootstrap = Some(ou_frontend_host::public_pages::StatusPageBootstrap {
        status_page_id: "sp-1".to_string(),
        host: "</script><!--".to_string(),
        is_open_to_everyone: false,
    });
    resolver.status_pages.insert("sp-1".to_string(), page);
    let host = spa_host(config, Arc::new(resolver), None);

    // Each "<", ">" and "&", and the line and paragraph separators, as its JavaScript escape.
    let escape = |c: char| format!("\\u{:04x}", u32::from(c));
    let (lt, gt, amp) = (escape('<'), escape('>'), escape('&'));
    let separators = format!("{}{}", escape('\u{2028}'), escape('\u{2029}'));
    let escaped_env = format!(
        "\"STATUS_PAGE_CNAME_RECORD\":\"{lt}/script{gt}{lt}script{gt}alert(1){lt}/script{gt} {amp} {lt}!-- {separators}\""
    );
    let dashboard = body_text(get(&host, "oneuptime.test", "/dashboard", &[]).await?).await?;
    assert!(dashboard.contains(&escaped_env), "{dashboard}");
    assert!(!dashboard.contains("<script>alert(1)"));

    let status = body_text(get(&host, "oneuptime.test", "/status-page/sp-1", &[]).await?).await?;
    assert!(status.contains(&escaped_env));
    let escaped_bootstrap = format!("\"host\":\"{lt}/script{gt}{lt}!--\"");
    assert!(
        status.contains("window.__ONEUPTIME_STATUS_PAGE__ = "),
        "status page HTML must set window.__ONEUPTIME_STATUS_PAGE__: {status}"
    );
    assert!(
        !status.contains("window.STATUS_PAGE_BOOTSTRAP"),
        "status page HTML must NOT emit legacy window.STATUS_PAGE_BOOTSTRAP: {status}"
    );
    assert!(status.contains(&escaped_bootstrap), "{status}");

    // When a status page has no bootstrap payload (e.g. preview or unresolved), the inline
    // bootstrap script is omitted completely rather than writing `= null`.
    let mut no_boot_resolver = InMemoryFrontendResolver::default();
    let mut no_boot_page = status_page("sp-2");
    no_boot_page.bootstrap = None;
    no_boot_resolver
        .status_pages
        .insert("sp-2".to_string(), no_boot_page);
    let no_boot_host = spa_host(primary_config(), Arc::new(no_boot_resolver), None);
    let no_boot_html =
        body_text(get(&no_boot_host, "oneuptime.test", "/status-page/sp-2", &[]).await?).await?;
    assert!(
        !no_boot_html.contains("__ONEUPTIME_STATUS_PAGE__"),
        "bootstrap script must be omitted when bootstrap is None: {no_boot_html}"
    );
    assert!(
        !no_boot_html.contains("STATUS_PAGE_BOOTSTRAP"),
        "legacy bootstrap global must never appear: {no_boot_html}"
    );

    // env.js is a script file of its own: plain JSON, as getFrontendEnvironmentScript writes it.
    assert!(host
        .render_env_js()
        .contains(r#""STATUS_PAGE_CNAME_RECORD":"</script><script>alert(1)</script> & <!-- "#));
    Ok(())
}

/// A public dashboard whose link answers nobody - private, or no such dashboard - is a 404
/// kept out of search results (`applyPublicPageNotFound`: X-Robots-Tag: noindex, nofollow), at
/// its address under /public-dashboard and on its own domain.
async fn a_public_dashboard_answering_nobody_is_kept_out_of_search_results(
    store: Store,
) -> TestResult {
    let Some(mut pages) = Pages::new(store).await? else {
        return Ok(());
    };
    let private = pages
        .dashboard(Dashboard {
            public: false,
            ..Dashboard::titled("Private", "Shared with its project only")
        })
        .await?;
    let gone = pages
        .dashboard(Dashboard::titled("Gone", "Deleted"))
        .await?;
    pages.dashboard_domain(&gone, "gone.acme.test").await?;
    pages.delete_dashboard(&gone).await?;
    let host = spa_host(primary_config(), pages.resolver().await?, None);

    for (on, uri) in [
        ("oneuptime.test", format!("/public-dashboard/{private}")),
        (
            "oneuptime.test",
            "/public-dashboard/dash-unknown".to_string(),
        ),
        ("gone.acme.test", "/".to_string()),
    ] {
        let answer = get(&host, on, &uri, &[]).await?;
        assert_eq!(answer.status(), StatusCode::NOT_FOUND, "{on}{uri}");
        assert_eq!(
            header_of(&answer, "x-robots-tag").as_deref(),
            Some("noindex, nofollow"),
            "{on}{uri}"
        );
    }
    // Bare `/public-dashboard` and `/status-page` (with or without a trailing slash)
    // name no specific page and must return HTTP 200 rather than resolving `Host`
    // as a custom domain (status-check.sh checks `localhost/public-dashboard`).
    for (on, uri) in [
        ("oneuptime.test", "/public-dashboard"),
        ("oneuptime.test", "/public-dashboard/"),
        ("localhost", "/public-dashboard"),
        ("oneuptime.test", "/status-page"),
        ("oneuptime.test", "/status-page/"),
        ("localhost", "/status-page"),
    ] {
        let answer = get(&host, on, uri, &[]).await?;
        assert_eq!(answer.status(), StatusCode::OK, "{on}{uri}");
    }
    Ok(())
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

/// express.static reads a file's address decoded (`send` decodes it): a built file whose name
/// a URL has to encode is served.
#[tokio::test]
async fn a_built_file_whose_name_is_encoded_is_served() -> TestResult {
    use axum::http::StatusCode;
    use ou_frontend_host::spa::{InMemoryFrontendResolver, SpaApp};

    let root = tempfile::tempdir()?;
    let dashboard = root.path().join("dashboard");
    std::fs::create_dir_all(dashboard.join("assets/img"))?;
    std::fs::write(dashboard.join("assets/img/my logo.png"), b"png")?;
    let mut config = primary_config();
    config
        .app_public_dirs
        .insert(SpaApp::Dashboard, dashboard.clone());
    let host = spa_host(config, Arc::new(InMemoryFrontendResolver::default()), None);

    let logo = get(
        &host,
        "oneuptime.test",
        "/dashboard/assets/img/my%20logo.png",
        &[],
    )
    .await?;
    assert_eq!(logo.status(), StatusCode::OK);
    assert_eq!(
        header_of(&logo, "content-type").as_deref(),
        Some("image/png")
    );
    assert_eq!(body_text(logo).await?, "png");

    // An address decodeURIComponent cannot decode names no file.
    std::fs::write(dashboard.join("assets/img/100%.png"), b"png")?;
    let undecodable = get(
        &host,
        "oneuptime.test",
        "/dashboard/assets/img/100%.png",
        &[],
    )
    .await?;
    assert_eq!(undecodable.status(), StatusCode::NOT_FOUND);
    let encoded = get(
        &host,
        "oneuptime.test",
        "/dashboard/assets/img/100%25.png",
        &[],
    )
    .await?;
    assert_eq!(encoded.status(), StatusCode::OK);
    Ok(())
}

/// Only the files nginx's static-file locations match are kept for a year.
#[test]
fn only_hashed_chunks_tailwind_and_fonts_are_kept() {
    use ou_frontend_host::ingress::static_asset_cache_key;

    for path in [
        "/dashboard/dist/Index",
        "/dashboard/dist/Index-ABCDEFGH.txt",
        "/dashboard/dist/-ABCDEFGH.js",
        "/dashboard/dist/Index-ABCDEFG.js",
        "/dashboard/dist/Index-abcdefgh.js",
        "/status-page/assets/js/tailwind-3.4.5.css",
        "/status-page/assets/js/tailwind-.js",
        "/status-page/assets/js/tailwind-3.x.js",
        "/status-page/assets/fonts/.woff2",
        "/status-page/assets/img/logo.png",
        "/oneuptime-assets/fonts/inter/inter-latin.0123456789.woff",
        "/oneuptime-assets/fonts/inter-latin.woff2",
        "/oneuptime-assets/fonts/inter/inter-latin.0123456789ab.woff2",
        "/oneuptime-assets/fonts/inter/inter-latin.ABCDEF0123.woff2",
        "/oneuptime-assets/fonts/inter/inter-.0123456789.woff2",
        "/oneuptime-assets/fonts/inter/inter-Latin.0123456789.woff2",
        "/oneuptime-assets/fonts/vazirmatn/vazirmatn-persian.0123456789.woff2",
        "/fonts/inter/inter-latin.0123456789.woff2",
    ] {
        assert_eq!(
            static_asset_cache_key("oneuptime.test", path),
            None,
            "{path}"
        );
    }
    assert_eq!(
        static_asset_cache_key("oneuptime.test", "/dashboard/dist/chunks/Index-ABCDEF12.js")
            .as_deref(),
        Some("oneuptime.test:/dashboard/dist/chunks/Index-ABCDEF12.js")
    );
    assert_eq!(
        static_asset_cache_key("oneuptime.test", "/status-page/assets/js/tailwind-3.4.5.js")
            .as_deref(),
        Some("oneuptime.test:/status-page/assets/js/tailwind-3.4.5.js")
    );
    // The vendored fonts are the same file on every host: kept once, by path.
    for font in [
        "/oneuptime-assets/fonts/inter/inter-latin-ext.0123456789.woff2",
        "/oneuptime-assets/fonts/vazirmatn/vazirmatn-arabic.abcdef0123.woff2",
    ] {
        assert_eq!(
            static_asset_cache_key("Status.Acme.Test", font).as_deref(),
            Some(font)
        );
    }
}

/// A client's bucket is forgotten once 100,000 are tracked and it has been quiet for a minute:
/// it starts again with a full burst, while a client seen within the minute keeps its bucket.
#[test]
fn the_rate_limiter_forgets_clients_quiet_for_a_minute() {
    use ou_frontend_host::ingress::EdgeRateLimiter;
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    use std::time::{Duration, Instant};

    let limiter = EdgeRateLimiter::new(0.1, 100.0);
    let t0 = Instant::now();
    let quiet = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1));
    let recent = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 2));
    let passes = |ip: IpAddr, at: Instant| (0..150).filter(|_| limiter.check(ip, at)).count();

    assert_eq!(passes(quiet, t0), 100);
    assert_eq!(passes(recent, t0 + Duration::from_secs(30)), 100);
    // 99,999 more clients, all last seen at t0: 100,001 buckets.
    for n in 0..99_999_u128 {
        assert!(limiter.check(IpAddr::V6(Ipv6Addr::from(n + 1)), t0));
    }

    let later = t0 + Duration::from_secs(61);
    assert!(limiter.check(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 3)), later));
    // Forgotten: a full burst again, where its old bucket would have refilled 6 tokens.
    assert_eq!(passes(quiet, later), 100);
    // Seen 31 seconds ago: its bucket refilled 3.1 tokens.
    assert_eq!(passes(recent, later), 3);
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

/// No page data - a lookup that failed, or nothing named - renders Node's defaults with a 200;
/// a feed or llms.txt without its page is a 404. A resolver that reads no forms or domains
/// names no form and serves no page's own code.
#[tokio::test]
async fn pages_without_page_data_are_rendered_as_node_renders_them() -> TestResult {
    use ou_frontend_host::spa::SpaHostState;

    let host = SpaHostState {
        config: Arc::new(primary_config()),
        branding: Arc::new(ou_frontend_host::spa::StaticProductBrandingProvider(None)),
        resolver: Arc::new(KnowsNoPages),
        rss_limiter: Arc::new(ou_frontend_host::ingress::EdgeRateLimiter::default()),
        calendar_limits: ou_frontend_host::in_process_calendar_limits(),
    };
    let id = "5f3c3b2a-1d4e-4f6a-8b7c-9d0e1f2a3b4c";
    let preview = get(&host, "oneuptime.test", &format!("/status-page/{id}"), &[]).await?;
    assert_eq!(preview.status(), StatusCode::OK);
    assert_eq!(
        header_of(&preview, "x-robots-tag").as_deref(),
        Some("noindex, nofollow")
    );
    assert!(body_text(preview)
        .await?
        .contains("<title>Status Page</title>"));
    let on_its_domain = get(&host, "status.acme.test", "/", &[]).await?;
    assert_eq!(on_its_domain.status(), StatusCode::OK);
    assert_eq!(header_of(&on_its_domain, "x-robots-tag"), None);
    for (on, uri) in [
        ("oneuptime.test", format!("/public-dashboard/{id}")),
        ("oneuptime.test", "/public-dashboard".to_string()),
        ("oneuptime.test", "/status-page".to_string()),
    ] {
        let answer = get(&host, on, &uri, &[]).await?;
        assert_eq!(answer.status(), StatusCode::OK, "{on}{uri}");
    }
    for (on, uri) in [
        ("status.acme.test", "/rss".to_string()),
        ("status.acme.test", "/maintenance.ics".to_string()),
        ("status.acme.test", "/llms.txt".to_string()),
        ("oneuptime.test", format!("/public-dashboard/{id}/llms.txt")),
    ] {
        let answer = get(&host, on, &uri, &[]).await?;
        assert_eq!(answer.status(), StatusCode::NOT_FOUND, "{on}{uri}");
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

/// A resolver that says nothing of accounts or admins leaves /accounts where it is - no first
/// account to make - and /admin to the app, which asks for the admin's session itself.
#[tokio::test]
async fn a_resolver_saying_nothing_of_accounts_or_admins_gates_nothing() -> TestResult {
    use axum::http::StatusCode;
    use ou_frontend_host::spa::SpaHostState;
    use std::sync::Arc;

    let host = SpaHostState {
        config: Arc::new(primary_config()),
        branding: Arc::new(ou_frontend_host::spa::StaticProductBrandingProvider(None)),
        resolver: Arc::new(KnowsNoPages),
        rss_limiter: Arc::new(ou_frontend_host::ingress::EdgeRateLimiter::default()),
        calendar_limits: ou_frontend_host::in_process_calendar_limits(),
    };
    let accounts = get(&host, "oneuptime.test", "/accounts", &[]).await?;
    assert_eq!(accounts.status(), StatusCode::OK);
    assert_eq!(header_of(&accounts, "location"), None);
    let admin = get(&host, "oneuptime.test", "/admin", &[]).await?;
    assert_eq!(admin.status(), StatusCode::OK);
    assert!(body_text(admin).await?.contains(r#"data-app="admin""#));
    Ok(())
}

/// Node's `ensureMasterAdminPageAccess`: the admin dashboard's page goes to a master admin, and
/// to anyone with no session or an expired one (the app then signs them in, or renews); anyone
/// else signed in is turned away, and so is a session that cannot be read, with why.
async fn the_admin_page_is_refused_to_anyone_signed_in_who_is_not_a_master_admin(
    store: Store,
) -> TestResult {
    let Some(mut pages) = Pages::new(store).await? else {
        return Ok(());
    };
    let admin = pages.session(true).await?;
    let member = pages.session(false).await?;
    let host = spa_host(primary_config(), pages.resolver().await?, None);
    let admin_cookie = format!("user-token={admin}");
    let admin_bearer = format!("Bearer {admin}");
    let member_basic = format!("Basic {member}");
    let served: [&[(&'static str, &str)]; 6] = [
        &[],
        &[("cookie", &admin_cookie)],
        &[("authorization", &admin_bearer)],
        &[("cookie", "theme=dark; user-token=expired-token")],
        &[("cookie", "user-token=")],
        &[("authorization", &member_basic)],
    ];
    for headers in served {
        let admin = get(&host, "oneuptime.test", "/admin", headers).await?;
        assert_eq!(admin.status(), StatusCode::OK, "{headers:?}");
        assert!(body_text(admin).await?.contains(r#"data-app="admin""#));
    }
    let member_cookies = format!("theme=dark; user-token={member}");
    let member_bearer = format!("Bearer {member}");
    let member_cookie = format!("user-token={member}");
    let refused: [&[(&'static str, &str)]; 3] = [
        &[("cookie", &member_cookies)],
        &[("authorization", &member_bearer)],
        &[("cookie", &member_cookie), ("authorization", &admin_bearer)],
    ];
    for headers in refused {
        let answer = get(&host, "oneuptime.test", "/admin", headers).await?;
        assert_eq!(
            answer.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{headers:?}"
        );
        assert_eq!(
            header_of(&answer, "cache-control").as_deref(),
            Some("no-cache, no-store, must-revalidate")
        );
        let body: Value = serde_json::from_str(&body_text(answer).await?)?;
        assert_eq!(body, json!({ "message": NOT_A_MASTER_ADMIN_MESSAGE }));
    }

    // Sessions that cannot be read: in memory, the resolver says so; on PostgreSQL, the
    // database is gone.
    let Some(mut unreadable) = Pages::new(store).await? else {
        return Ok(());
    };
    let admin = unreadable.session(true).await?;
    unreadable.sessions_unreadable().await;
    let host = spa_host(primary_config(), unreadable.resolver().await?, None);
    let admin_cookie = format!("user-token={admin}");
    let answer = get(
        &host,
        "oneuptime.test",
        "/admin",
        &[("cookie", &admin_cookie)],
    )
    .await?;
    assert_eq!(answer.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body: Value = serde_json::from_str(&body_text(answer).await?)?;
    let message = body
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert!(!message.is_empty(), "{body}");
    if store == Store::Memory {
        assert_eq!(message, "Sessions cannot be read just now.");
    }
    let admin = get(&host, "oneuptime.test", "/admin", &[]).await?;
    assert_eq!(admin.status(), StatusCode::OK);
    Ok(())
}

/// An app's built files: none without its folder, a NUL names none, and a font a build hashes
/// is kept for a year with the primary host's security headers.
#[tokio::test]
async fn an_apps_built_files_are_served_as_express_static_serves_them() -> TestResult {
    use axum::http::StatusCode;
    use ou_frontend_host::spa::{InMemoryFrontendResolver, SpaApp};

    let no_folders = spa_host(
        primary_config(),
        Arc::new(InMemoryFrontendResolver::default()),
        None,
    );
    let missing = get(
        &no_folders,
        "oneuptime.test",
        "/status-page/dist/Index-ABCDEF12.js",
        &[],
    )
    .await?;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        header_of(&missing, "cache-control").as_deref(),
        Some("no-store")
    );

    let root = tempfile::tempdir()?;
    let status_page = root.path().join("status-page");
    std::fs::create_dir_all(status_page.join("assets/fonts"))?;
    std::fs::write(status_page.join("assets/fonts/inter.woff2"), b"wOF2")?;
    std::fs::write(status_page.join("assets/fonts/a.woff2"), b"wOF2")?;
    let mut config = primary_config();
    config
        .app_public_dirs
        .insert(SpaApp::StatusPage, status_page);
    let host = spa_host(config, Arc::new(InMemoryFrontendResolver::default()), None);

    let font = get(
        &host,
        "oneuptime.test",
        "/status-page/assets/fonts/inter.woff2",
        &[("accept-encoding", "gzip, br")],
    )
    .await?;
    assert_eq!(font.status(), StatusCode::OK);
    assert_eq!(
        header_of(&font, "content-type").as_deref(),
        Some("font/woff2")
    );
    assert_eq!(
        header_of(&font, "cache-control").as_deref(),
        Some("public, max-age=31536000, immutable")
    );
    assert_eq!(
        header_of(&font, "x-content-type-options").as_deref(),
        Some("nosniff")
    );
    assert_eq!(header_of(&font, "x-frame-options").as_deref(), Some("DENY"));
    assert_eq!(header_of(&font, "content-encoding"), None);
    assert_eq!(body_text(font).await?, "wOF2");

    let nul = get(
        &host,
        "oneuptime.test",
        "/status-page/assets/fonts/a%00.woff2",
        &[],
    )
    .await?;
    assert_eq!(nul.status(), StatusCode::NOT_FOUND);
    Ok(())
}

/// A status page's maintenance calendar is counted per page and address, with the on-call
/// calendars' limits (`StatusPageMaintenanceCalendarFeed`): 60 requests a minute, then 429 with
/// when to come back; another page's calendar is counted apart.
async fn a_maintenance_calendar_is_counted_per_page_and_address(store: Store) -> TestResult {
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
    let host = spa_host(primary_config(), pages.resolver().await?, None);

    for request in 1..=60 {
        let ics = get(&host, "status.acme.test", "/maintenance.ics", &[]).await?;
        assert_eq!(ics.status(), StatusCode::OK, "request {request}");
    }
    let refused = get(&host, "status.acme.test", "/maintenance.ics", &[]).await?;
    assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(header_of(&refused, "retry-after").is_some());

    let elsewhere = get(
        &host,
        "oneuptime.test",
        &format!("/status-page/{other}/maintenance.ics"),
        &[],
    )
    .await?;
    assert_eq!(elsewhere.status(), StatusCode::OK);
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
    let host = spa_host(primary_config(), pages.resolver().await?, None);

    let rss = get(&host, "status.acme.test", "/rss", &[]).await?;
    assert_eq!(rss.status(), StatusCode::OK);
    assert_eq!(
        header_of(&rss, "content-type").as_deref(),
        Some("application/rss+xml; charset=utf-8")
    );
    let ics = get(&host, "status.acme.test", "/maintenance.ics", &[]).await?;
    assert_eq!(ics.status(), StatusCode::OK);
    assert_eq!(
        header_of(&ics, "content-type").as_deref(),
        Some("text/calendar; charset=utf-8")
    );
    // An id is found in whatever case it is written.
    let mixed_case = format!("/status-page/{}/llms.txt", mixed.to_uppercase());
    let mixed = get(&host, "oneuptime.test", &mixed_case, &[]).await?;
    assert_eq!(mixed.status(), StatusCode::OK);
    assert!(body_text(mixed).await?.starts_with("# SP-Mixed status"));

    for (on, uri) in [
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
        let answer = get(&host, on, &uri, &[]).await?;
        assert_eq!(answer.status(), StatusCode::NOT_FOUND, "{on}{uri}");
        assert_eq!(
            header_of(&answer, "content-type").as_deref(),
            Some("text/plain; charset=utf-8"),
            "{on}{uri}"
        );
        assert_eq!(
            header_of(&answer, "x-robots-tag").as_deref(),
            Some("noindex, nofollow"),
            "{on}{uri}"
        );
    }

    // A feed's address with more than an id in it is a page of the app, not a feed.
    for uri in [
        "/status-page/a/b/rss",
        "/status-page/a/b/maintenance.ics",
        "/status-page/a/b/llms.txt",
        "/public-dashboard/a/b/llms.txt",
    ] {
        let answer = get(&host, "oneuptime.test", uri, &[]).await?;
        assert_eq!(answer.status(), StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(
            header_of(&answer, "content-type").as_deref(),
            Some("text/html; charset=utf-8"),
            "{uri}"
        );
    }
    Ok(())
}

/// The primary host's apps are not served on a custom domain - neither their pages nor their
/// env.js - while accounts' files are; a domain no page claims is the status page it names, and
/// none answers.
async fn a_custom_domain_serves_only_its_own_pages(store: Store) -> TestResult {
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
    let host = spa_host(primary_config(), Arc::clone(&resolver), None);

    // Its feeds are the page's the host names, its port aside (`req.hostname`).
    let rss = get(&host, "status.acme.test:8443", "/rss", &[]).await?;
    assert_eq!(rss.status(), StatusCode::OK);
    assert!(body_text(rss)
        .await?
        .contains("<title>Acme Status Updates</title>"));
    let ics = get(&host, "status.acme.test:8443", "/maintenance.ics", &[]).await?;
    assert_eq!(ics.status(), StatusCode::OK);
    // A form's page is served at a Host `getRequestHost` reads; at any other, the status
    // page's, which no page answers.
    let form = get(&host, "form.acme.test", "/", &[]).await?;
    assert_eq!(form.status(), StatusCode::OK);
    assert!(body_text(form).await?.contains("Report an Issue"));
    let form_at_no_port = get(&host, "form.acme.test:99999", "/", &[]).await?;
    assert_eq!(form_at_no_port.status(), StatusCode::NOT_FOUND);
    assert!(body_text(form_at_no_port)
        .await?
        .contains("<title>Status Page Not Found</title>"));
    // A page's own code is served on its own domain alone.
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

    for uri in [
        "/dashboard/env.js",
        "/admin/env.js",
        "/dashboard",
        "/admin/users",
    ] {
        let answer = get(&host, "status.acme.test", uri, &[]).await?;
        assert_eq!(answer.status(), StatusCode::NOT_FOUND, "{uri}");
    }
    let accounts_env = get(&host, "status.acme.test", "/accounts/env.js", &[]).await?;
    assert_eq!(accounts_env.status(), StatusCode::OK);

    let unknown = get(&host, "nobody.acme.test", "/", &[]).await?;
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        header_of(&unknown, "x-robots-tag").as_deref(),
        Some("noindex, nofollow")
    );
    assert_eq!(header_of(&unknown, "content-security-policy"), None);
    assert!(body_text(unknown)
        .await?
        .contains("<title>Status Page Not Found</title>"));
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
async fn ingress_static_ranges_if_range_no_cache_and_spa_feed_dispatch_edge_cases() -> TestResult {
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

    // SpaHostState::handle_feed_request (POST -> None, HEAD strips body, X-Forwarded-Proto,
    // empty Host authority, primary host skipped fallback path).
    let host = spa_host(
        primary_config(),
        Arc::new(InMemoryFrontendResolver::default()),
        None,
    );
    let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
    let uri: Uri = "/llms.txt".parse()?;
    assert!(host
        .handle_feed_request(&Method::POST, &HeaderMap::new(), &uri, ip)
        .await
        .is_none());
    let mut proto_headers = HeaderMap::new();
    proto_headers.insert("x-forwarded-proto", HeaderValue::from_static("https, http"));
    let head_resp = host
        .handle_feed_request(&Method::HEAD, &proto_headers, &uri, ip)
        .await
        .ok_or("head feed response")?;
    assert_eq!(head_resp.status(), StatusCode::NOT_FOUND);
    assert!(body_text(head_resp).await?.is_empty());

    let mut http_proto = HeaderMap::new();
    http_proto.insert("x-forwarded-proto", HeaderValue::from_static("http"));
    let skip_resp = host
        .handle_request_with_method(&Method::GET, &http_proto, &"/api/unknown".parse()?, ip)
        .await;
    assert_eq!(skip_resp.status(), StatusCode::NOT_FOUND);

    // Empty Host header on /maintenance.ics exercises calendar_limit_key("") and empty authority fallback.
    let empty_host_cal = host
        .handle_feed_request(
            &Method::GET,
            &HeaderMap::new(),
            &"/maintenance.ics".parse()?,
            ip,
        )
        .await
        .ok_or("empty host cal")?;
    assert_eq!(empty_host_cal.status(), StatusCode::NOT_FOUND);

    // Custom-domain RSS, maintenance.ics, status-page & dashboard llms.txt with empty meta.id.
    let mut resolver = InMemoryFrontendResolver::default();
    let custom_host_name = "blank-id.example.test";
    let mut rss_blank_id = ou_frontend_host::feeds::StatusPageRssFeedData {
        status_page_id: String::new(),
        title: "Blank ID Page".into(),
        description: "Desc".into(),
        is_open_to_everyone: true,
        ..ou_frontend_host::feeds::StatusPageRssFeedData::default()
    };
    rss_blank_id.last_build_date = Some(chrono::Utc::now());
    resolver
        .rss_feeds
        .insert(custom_host_name.to_string(), rss_blank_id);
    resolver.maintenance_calendars.insert(
        custom_host_name.to_string(),
        ou_frontend_host::feeds::StatusPageMaintenanceFeedData {
            status_page_id: String::new(),
            page_title: "Blank ID Page".into(),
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
        custom_host_name.to_string(),
        ou_frontend_host::spa::StatusPageDocumentMeta {
            id: String::new(),
            title: "Blank ID Page".into(),
            ..ou_frontend_host::spa::StatusPageDocumentMeta::default()
        },
    );
    let dash_host_name = "blank-dash.example.test";
    resolver.custom_domains.insert(
        dash_host_name.to_string(),
        ou_frontend_host::spa::CustomDomainKind::DashboardDomain {
            dashboard_id: String::new(),
        },
    );
    resolver.public_dashboards.insert(
        dash_host_name.to_string(),
        ou_frontend_host::spa::PublicDashboardDocumentMeta {
            id: String::new(),
            title: "Blank ID Dash".into(),
            ..ou_frontend_host::spa::PublicDashboardDocumentMeta::default()
        },
    );
    let feed_host = spa_host(primary_config(), Arc::new(resolver), None);
    let mut sp_h = HeaderMap::new();
    sp_h.insert(
        header::HOST,
        HeaderValue::from_static("blank-id.example.test"),
    );
    sp_h.insert("x-forwarded-proto", HeaderValue::from_static("https, http"));
    let rss_head = feed_host
        .handle_feed_request(&Method::HEAD, &sp_h, &"/rss".parse()?, ip)
        .await
        .ok_or("rss head")?;
    assert_eq!(rss_head.status(), StatusCode::OK);
    assert!(body_text(rss_head).await?.is_empty());

    let mut sp_http = HeaderMap::new();
    sp_http.insert(
        header::HOST,
        HeaderValue::from_static("blank-id.example.test"),
    );
    sp_http.insert("x-forwarded-proto", HeaderValue::from_static("http"));
    let cal_get = feed_host
        .handle_feed_request(&Method::GET, &sp_http, &"/maintenance.ics".parse()?, ip)
        .await
        .ok_or("cal get")?;
    assert_eq!(cal_get.status(), StatusCode::OK);

    // Subpath preview RSS with empty Host header exercises request_host_authority fallback.
    let preview_no_host = feed_host
        .handle_feed_request(
            &Method::GET,
            &HeaderMap::new(),
            &"/status-page/blank-id.example.test/rss".parse()?,
            ip,
        )
        .await
        .ok_or("preview no host")?;
    assert_eq!(preview_no_host.status(), StatusCode::OK);

    // Primary-host non-skipped path falls through to Dashboard SPA document.
    let mut primary_h = HeaderMap::new();
    primary_h.insert(header::HOST, HeaderValue::from_static("oneuptime.test"));
    let dash_fallback = feed_host
        .handle_request(&primary_h, &"/projects/demo".parse()?, ip)
        .await;
    assert_eq!(dash_fallback.status(), StatusCode::OK);
    let sp_llms = feed_host
        .handle_feed_request(&Method::GET, &sp_h, &"/llms.txt".parse()?, ip)
        .await
        .ok_or("sp llms")?;
    assert_eq!(sp_llms.status(), StatusCode::OK);
    let mut dash_h = HeaderMap::new();
    dash_h.insert(
        header::HOST,
        HeaderValue::from_static("blank-dash.example.test"),
    );
    let dash_llms = feed_host
        .handle_feed_request(&Method::GET, &dash_h, &"/llms.txt".parse()?, ip)
        .await
        .ok_or("dash llms")?;
    assert_eq!(dash_llms.status(), StatusCode::OK);

    // Public-pages CSS selector class parser edge cases (escaped quotes, unclosed comment,
    // @-webkit-keyframes, @font-face, attribute escapes, numeric `.5`, trailing backslash).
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

    Ok(())
}
