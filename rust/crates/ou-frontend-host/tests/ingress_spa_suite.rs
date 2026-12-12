//! Pins `ou_frontend_host::ingress` and `ou_frontend_host::spa` to what they port: nginx's
//! ingress (packages/Nginx/default.conf.template, nginx.conf, packages/Nginx/Tests) and the
//! App's frontend host (packages/App/FeatureSet/Frontend, packages/App/FeatureSet/Install).

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// nginx.conf's `$oneuptime_logged_referer` map is `~*`: a token parameter is redacted whatever
/// its case (packages/Nginx/Tests/OnCallTokenLogRedaction.test.js redacts `?PAGETOKEN=`).
#[test]
fn a_referer_token_is_redacted_in_any_case() {
    use ou_frontend_host::ingress::redact_referer;

    for (referer, logged) in [
        (
            "https://oneuptime.example.com/api/user-notification-log-timeline/acknowledge-page/123?PAGETOKEN=eyJ",
            "https://oneuptime.example.com/api/user-notification-log-timeline/acknowledge-page/123?[REDACTED]",
        ),
        (
            "https://oneuptime.example.com/accounts/register?email=alice@example.com&Token=eyJ",
            "https://oneuptime.example.com/accounts/register?[REDACTED]",
        ),
        (
            "https://oneuptime.example.com/api/user-notification-log-timeline/pass-on-page/7?foo=1&pageToken=eyJ",
            "https://oneuptime.example.com/api/user-notification-log-timeline/pass-on-page/7?[REDACTED]",
        ),
    ] {
        assert_eq!(redact_referer(referer), logged);
    }

    // What the map leaves as it is: no query, no token parameter, a parameter that only starts
    // or ends like one, a `token` without a value, and a `token=` after a second `?`.
    for referer in [
        "",
        "https://oneuptime.example.com/dashboard/incidents",
        "https://oneuptime.example.com/dashboard/incidents?page=2&sort=desc",
        "https://oneuptime.example.com/dashboard/logs?query=pageTokenName",
        "https://oneuptime.example.com/status-page/my-page?timezone=UTC",
        "https://oneuptime.example.com/accounts?xtoken=1&tokens=2",
        "https://oneuptime.example.com/accounts?token",
        "https://oneuptime.example.com/accounts?a=1?token=2",
    ] {
        assert_eq!(redact_referer(referer), referer);
    }

    // A Referer that is only a query: nginx's base is one character at least, so its map logs
    // this as it is. Here it is redacted, as it carries the same token.
    assert_eq!(redact_referer("?token=eyJ"), "?[REDACTED]");
}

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

/// nginx's own 502, 503 and 504 on the primary server (`error_page 502 503 504
/// $oneuptime_unavailable_answer`): the page for a browser, JSON for everything else, each as
/// packages/Nginx/default.conf.template writes it and keeping its status.
#[tokio::test]
async fn the_unavailable_answers_are_the_ones_nginx_gives() -> TestResult {
    use axum::http::StatusCode;
    use ou_frontend_host::ingress::upstream_unavailable_response;

    const PAGE: &str = r#"<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><meta name="color-scheme" content="light dark"><meta http-equiv="refresh" content="10"><title>OneUptime is temporarily unavailable</title></head><body style="margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;font-family:system-ui,-apple-system,sans-serif"><p style="margin:0 16px;font-size:15px;text-align:center">OneUptime is temporarily unavailable. This page tries again by itself every 10 seconds.</p></body></html>"#;
    const JSON: &str =
        r#"{"error":"OneUptime is temporarily unavailable. Try again in a few seconds."}"#;

    for (status, accept) in [
        (StatusCode::BAD_GATEWAY, "text/html,application/xhtml+xml"),
        (StatusCode::SERVICE_UNAVAILABLE, "TEXT/HTML"),
        (StatusCode::GATEWAY_TIMEOUT, "text/html;q=0.9"),
    ] {
        let page = upstream_unavailable_response(status, Some(accept));
        assert_eq!(page.status(), status);
        assert_eq!(
            header_of(&page, "content-type").as_deref(),
            Some("text/html; charset=utf-8")
        );
        assert_eq!(header_of(&page, "retry-after").as_deref(), Some("10"));
        assert_eq!(
            header_of(&page, "cache-control").as_deref(),
            Some("no-cache, no-store, must-revalidate")
        );
        assert_eq!(body_text(page).await?, PAGE);
    }

    for accept in [None, Some("application/json"), Some("*/*")] {
        let json = upstream_unavailable_response(StatusCode::GATEWAY_TIMEOUT, accept);
        assert_eq!(json.status(), StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(
            header_of(&json, "content-type").as_deref(),
            Some("application/json")
        );
        assert_eq!(header_of(&json, "retry-after").as_deref(), Some("10"));
        assert_eq!(body_text(json).await?, JSON);
    }

    // nginx sends nothing else there; any other status asked for answers 503.
    let other = upstream_unavailable_response(StatusCode::INTERNAL_SERVER_ERROR, None);
    assert_eq!(other.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body_text(other).await?, JSON);
    Ok(())
}

/// What the App answers a micro-cached request: its status, headers and body, or why it could
/// not be reached.
type AppAnswer = Result<(axum::http::StatusCode, axum::http::HeaderMap, bytes::Bytes), String>;

/// `get_or_fetch`'s `fetch`, one type for every answer: every call through it runs one copy of
/// the generic wrapper.
fn app_answers(answer: AppAnswer) -> impl FnOnce() -> std::future::Ready<AppAnswer> {
    move || std::future::ready(answer)
}

/// The micro-cache's key for a request at `request_uri` on a status page's own domain.
fn micro_key(request_uri: &str) -> ou_frontend_host::ingress::MicroCacheKey {
    ou_frontend_host::ingress::MicroCacheKey {
        scheme: "https".to_string(),
        host: "status.acme.test".to_string(),
        request_uri: request_uri.to_string(),
    }
}

/// The App is stopped and nginx never kept the page: the 502 nginx answers when it cannot
/// reach the App (packages/Nginx/Tests/StatusPageMicroCache.test.js: "a page nginx never kept
/// is the 502 it was").
#[tokio::test]
async fn a_page_never_kept_is_a_502_while_the_app_is_unreachable() -> TestResult {
    use axum::http::StatusCode;
    use ou_frontend_host::ingress::StatusPageMicroCache;
    use std::time::Instant;

    let cache = StatusPageMicroCache::default();
    let never_kept = cache
        .get_or_fetch(
            micro_key("/status-page-api/summary/never-kept"),
            false,
            "0000000a-never-kept",
            Instant::now(),
            app_answers(Err("connection refused".to_string())),
        )
        .await;
    assert_eq!(never_kept.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(header_of(&never_kept, "retry-after").as_deref(), Some("10"));
    Ok(())
}

/// The App's 200 that any cache may keep for `max_age` seconds.
fn keepable(body: &'static str, max_age: u64) -> AppAnswer {
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_str(&format!("public, max-age={max_age}"))
            .map_err(|error| error.to_string())?,
    );
    Ok((
        axum::http::StatusCode::OK,
        headers,
        bytes::Bytes::from_static(body.as_bytes()),
    ))
}

/// `proxy_cache_use_stale error timeout http_500 http_502 http_503 http_504`: the kept answer
/// is served for those, and any other answer of the App - a 501, a 505 - is passed on.
#[tokio::test]
async fn only_the_failures_nginx_names_are_answered_from_a_stale_copy() -> TestResult {
    use axum::http::{HeaderMap, StatusCode};
    use bytes::Bytes;
    use ou_frontend_host::ingress::StatusPageMicroCache;
    use std::time::{Duration, Instant};

    let cache = StatusPageMicroCache::default();
    let filled = Instant::now();
    let expired = filled + Duration::from_secs(20);

    for status in [500_u16, 502, 503, 504, 501, 505] {
        let key = micro_key(&format!("/status-page-api/summary/{status}"));
        let first = cache
            .get_or_fetch(
                key.clone(),
                false,
                "00000001-fill",
                filled,
                app_answers(keepable("kept", 10)),
            )
            .await;
        assert_eq!(header_of(&first, "x-cache-status").as_deref(), Some("MISS"));

        let failed = StatusCode::from_u16(status)?;
        let answer = cache
            .get_or_fetch(
                key,
                false,
                "00000002-after",
                expired,
                app_answers(Ok((
                    failed,
                    HeaderMap::new(),
                    Bytes::from_static(b"failed"),
                ))),
            )
            .await;
        if matches!(status, 500 | 502 | 503 | 504) {
            assert_eq!(answer.status(), StatusCode::OK, "{status}");
            assert_eq!(
                header_of(&answer, "x-cache-status").as_deref(),
                Some("STALE")
            );
            assert_eq!(body_text(answer).await?, "kept");
        } else {
            assert_eq!(answer.status(), failed);
            assert_eq!(
                header_of(&answer, "x-cache-status").as_deref(),
                Some("EXPIRED"),
                "{status}"
            );
            assert_eq!(body_text(answer).await?, "failed");
        }
    }
    Ok(())
}

/// `proxy_hide_header X-Request-Id`: the X-Request-Id of the App's answer never reaches the
/// caller, even where the request's own cannot be written as a header.
#[tokio::test]
async fn the_apps_request_id_is_never_passed_on() -> TestResult {
    use axum::http::{HeaderMap, HeaderValue, StatusCode};
    use bytes::Bytes;
    use ou_frontend_host::ingress::StatusPageMicroCache;
    use std::time::Instant;

    let mut app_headers = HeaderMap::new();
    app_headers.insert(
        "x-request-id",
        HeaderValue::from_static("deadbeef-filled-the-cache"),
    );
    let cache = StatusPageMicroCache::default();
    let answer = cache
        .get_or_fetch(
            micro_key("/status-page-api/overview/request-id"),
            true,
            "bad\nrequest-id",
            Instant::now(),
            app_answers(Ok((StatusCode::OK, app_headers, Bytes::from_static(b"{}")))),
        )
        .await;
    assert_eq!(header_of(&answer, "x-request-id"), None);
    assert_eq!(
        header_of(&answer, "x-cache-status").as_deref(),
        Some("BYPASS")
    );
    Ok(())
}

/// `/realtime` and `/mqtt` keep an idle WebSocket open for 300s (`proxy_read_timeout 300s`,
/// `proxy_send_timeout 300s`), on every host and listener.
#[test]
fn realtime_and_mqtt_wait_300_seconds() {
    use ou_frontend_host::ingress::classify_ingress_route;
    use std::time::Duration;

    for path in ["/realtime", "/realtime/socket.io/", "/mqtt"] {
        for (is_primary, is_tls) in [(true, true), (true, false), (false, true)] {
            assert_eq!(
                classify_ingress_route(path, is_primary, is_tls, false).timeout,
                Duration::from_secs(300),
                "{path}"
            );
        }
    }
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

/// `map "$arg_transport:$arg_sid" $realtime_backend { "websocket:" backend_app; ... }`: nginx's
/// `$arg_<name>` is the first argument of that name, matched in any case, and a map compares
/// a string in any case.
#[test]
fn realtime_arguments_are_read_as_nginx_reads_them() {
    use axum::http::{HeaderMap, Uri};
    use ou_frontend_host::ingress::{classify_realtime_routing, RealtimeRouting};

    let no_cookie = HeaderMap::new();
    assert_eq!(
        classify_realtime_routing(
            &Uri::from_static("/realtime/socket.io/?EIO=4&TRANSPORT=WebSocket"),
            &no_cookie
        ),
        RealtimeRouting::AnyReplica
    );
    for uri in [
        "/realtime/socket.io/?transport=polling&transport=websocket",
        "/realtime/socket.io/?transport=websocket&SID=abc&sid=",
    ] {
        assert!(
            matches!(
                classify_realtime_routing(&Uri::from_static(uri), &no_cookie),
                RealtimeRouting::StickyReplica { .. }
            ),
            "{uri}"
        );
    }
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
        bootstrap_json: serde_json::json!({ "statusPageId": id }),
        is_archived_or_missing: false,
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
    resolver: ou_frontend_host::spa::InMemoryFrontendResolver,
    branding: Option<ou_frontend_host::spa::ProductBranding>,
) -> ou_frontend_host::spa::SpaHostState {
    use std::sync::Arc;

    ou_frontend_host::spa::SpaHostState {
        config: Arc::new(config),
        branding: Arc::new(ou_frontend_host::spa::StaticProductBrandingProvider(
            branding,
        )),
        resolver: Arc::new(resolver),
        rss_limiter: Arc::new(ou_frontend_host::ingress::EdgeRateLimiter::default()),
    }
}

/// A GET of `uri` on `host`, with `extra` headers, from 192.0.2.1.
async fn get(
    host: &ou_frontend_host::spa::SpaHostState,
    on: &str,
    uri: &str,
    extra: &[(&'static str, &'static str)],
) -> Result<axum::response::Response, Box<dyn std::error::Error>> {
    use axum::http::{header, HeaderMap, HeaderValue, Uri};
    use std::net::{IpAddr, Ipv4Addr};

    let mut headers = HeaderMap::new();
    headers.insert(header::HOST, HeaderValue::from_str(on)?);
    for &(name, value) in extra {
        headers.insert(name, HeaderValue::from_static(value));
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
    let mut resolver = InMemoryFrontendResolver::default();
    let mut page = status_page("sp-1");
    page.bootstrap_json = serde_json::json!({ "host": "</script><!--" });
    resolver.status_pages.insert("sp-1".to_string(), page);
    let host = spa_host(config, resolver, None);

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
    let escaped_bootstrap = format!("{{\"host\":\"{lt}/script{gt}{lt}!--\"}}");
    assert!(status.contains(&escaped_bootstrap), "{status}");

    // env.js is a script file of its own: plain JSON, as getFrontendEnvironmentScript writes it.
    assert!(host
        .render_env_js()
        .contains(r#""STATUS_PAGE_CNAME_RECORD":"</script><script>alert(1)</script> & <!-- "#));
    Ok(())
}

/// A public dashboard whose link answers nobody - private, or no such dashboard - is a 404
/// kept out of search results (`applyPublicPageNotFound`: X-Robots-Tag: noindex, nofollow), at
/// its address under /public-dashboard and on its own domain.
#[tokio::test]
async fn a_public_dashboard_answering_nobody_is_kept_out_of_search_results() -> TestResult {
    use axum::http::StatusCode;
    use ou_frontend_host::spa::{
        CustomDomainKind, InMemoryFrontendResolver, PublicDashboardDocumentMeta,
    };

    let mut resolver = InMemoryFrontendResolver::default();
    resolver.public_dashboards.insert(
        "dash-private".to_string(),
        PublicDashboardDocumentMeta {
            id: "dash-private".to_string(),
            title: "Private".to_string(),
            description: "Shared with its project only".to_string(),
            theme: "light".to_string(),
            is_private_or_missing: true,
        },
    );
    resolver.custom_domains.insert(
        "gone.acme.test".to_string(),
        CustomDomainKind::DashboardDomain {
            dashboard_id: "dash-gone".to_string(),
        },
    );
    let host = spa_host(primary_config(), resolver, None);

    for (on, uri) in [
        ("oneuptime.test", "/public-dashboard/dash-private"),
        ("oneuptime.test", "/public-dashboard/dash-unknown"),
        ("gone.acme.test", "/"),
    ] {
        let answer = get(&host, on, uri, &[]).await?;
        assert_eq!(answer.status(), StatusCode::NOT_FOUND, "{on}{uri}");
        assert_eq!(
            header_of(&answer, "x-robots-tag").as_deref(),
            Some("noindex, nofollow"),
            "{on}{uri}"
        );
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
    let host = spa_host(config, InMemoryFrontendResolver::default(), None);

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
