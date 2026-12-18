//! Pins `ou_frontend_host::ingress` and `ou_frontend_host::spa` to what they port: nginx's
//! ingress (packages/Nginx/default.conf.template, nginx.conf, packages/Nginx/Tests) and the
//! App's frontend host (packages/App/FeatureSet/Frontend, packages/App/FeatureSet/Install).

use axum::http::StatusCode;
use ou_frontend_host::spa::{FrontendDomainResolver, NOT_A_MASTER_ADMIN_MESSAGE};
use ou_frontend_host::testing::{Dashboard, Page, Pages, Store};
use serde_json::{json, Value};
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

/// nginx's no-log location -
/// `^/api/(on-call-calendar/(user|schedule|project)|scheduled-maintenance-calendar/project|blocklist-feed|user-notification-log-timeline/(acknowledge-page|acknowledge|pass-on-page|call/gather-input)|custom-notification-channel/page)/` -
/// keeps the addresses whose path carries a credential out of the access log.
#[test]
fn credential_addresses_are_kept_out_of_the_access_log() {
    use ou_frontend_host::ingress::{classify_ingress_route, is_no_log_credential_url};

    for path in [
        "/api/on-call-calendar/user/tok",
        "/api/on-call-calendar/schedule/tok",
        "/api/on-call-calendar/project/tok",
        "/api/scheduled-maintenance-calendar/project/tok",
        "/api/blocklist-feed/tok",
        "/api/user-notification-log-timeline/acknowledge-page/1",
        "/api/user-notification-log-timeline/acknowledge/1",
        "/api/user-notification-log-timeline/pass-on-page/1",
        "/api/user-notification-log-timeline/call/gather-input/1",
        "/api/custom-notification-channel/page/1",
    ] {
        assert!(is_no_log_credential_url(path), "{path}");
        assert!(
            classify_ingress_route(path, true, true, false).suppress_access_log,
            "{path}"
        );
    }
    for path in [
        "/api/on-call-calendar/team/tok",
        "/api/on-call-calendar/user",
        "/api/scheduled-maintenance-calendar/other/tok",
        "/api/user-notification-log-timeline/list/1",
        "/api/user-notification-log-timeline/call/status/1",
        "/api/custom-notification-channel/other/1",
        "/on-call-calendar/user/tok",
        "/api/incident",
    ] {
        assert!(!is_no_log_credential_url(path), "{path}");
        assert!(
            !classify_ingress_route(path, true, true, false).suppress_access_log,
            "{path}"
        );
    }
}

/// The primary server's ingest locations, each with its `client_max_body_size` and timeouts,
/// and the custom-domain HTTP server's `/.well-known` rewrite.
#[test]
fn ingest_routes_carry_nginx_body_limits_and_timeouts() {
    use ou_frontend_host::ingress::{
        classify_ingress_route, UpstreamTarget, BODY_LIMIT_4_MIB, BODY_LIMIT_50_MIB,
    };
    use std::time::Duration;

    // `location ^~ /opentelemetry.proto.collector.`: gRPC, 4M, grpc_read/send_timeout 120s.
    let grpc = classify_ingress_route(
        "/opentelemetry.proto.collector.trace.v1.TraceService/Export",
        true,
        true,
        false,
    );
    assert_eq!(grpc.target, UpstreamTarget::Ingest);
    assert_eq!(grpc.max_body_bytes, BODY_LIMIT_4_MIB);
    assert_eq!(grpc.timeout, Duration::from_secs(120));
    assert!(grpc.unbuffered && grpc.is_ingest_tier);

    for path in [
        "/opamp/v1/message",
        "/security-events",
        "/security-events/batch",
        "/session-replay",
        "/services/collector/event",
    ] {
        let decision = classify_ingress_route(path, true, true, false);
        assert_eq!(decision.target, UpstreamTarget::Ingest, "{path}");
        assert_eq!(decision.max_body_bytes, BODY_LIMIT_4_MIB, "{path}");
        assert_eq!(decision.timeout, Duration::from_secs(60), "{path}");
        assert_eq!(decision.rewritten_path, path);
        assert!(decision.is_ingest_tier && !decision.unbuffered, "{path}");
    }
    for path in [
        "/kubernetes-cost",
        "/source-maps/upload",
        "/dsyms",
        "/syslog/v1/logs",
        "/server-monitor/response/ingest",
    ] {
        let decision = classify_ingress_route(path, true, true, false);
        assert_eq!(decision.target, UpstreamTarget::Ingest, "{path}");
        assert_eq!(decision.max_body_bytes, BODY_LIMIT_50_MIB, "{path}");
        assert_eq!(decision.timeout, Duration::from_secs(60), "{path}");
        assert_eq!(decision.rewritten_path, path);
    }

    // A custom domain over HTTP: `rewrite ^/\.well-known(.*)$ /api/status-page/.well-known$1`.
    let well_known = classify_ingress_route("/.well-known/security.txt", false, false, false);
    assert_eq!(well_known.target, UpstreamTarget::App);
    assert_eq!(
        well_known.rewritten_path,
        "/api/status-page/.well-known/security.txt"
    );
    assert_eq!(well_known.max_body_bytes, BODY_LIMIT_50_MIB);
    assert!(!well_known.redirect_to_https);
}

/// The caches say what they hold when printed.
#[test]
fn the_caches_print_how_much_they_hold() {
    use ou_frontend_host::ingress::{StaticAssetCache, StatusPageMicroCache};

    assert_eq!(
        format!("{:?}", StatusPageMicroCache::default()),
        "StatusPageMicroCache { entry_count: 0 }"
    );
    assert_eq!(
        format!("{:?}", StaticAssetCache::default()),
        "StaticAssetCache { entry_count: 0 }"
    );
}

/// A kept answer is served while fresh; once the App says the page may no longer be kept
/// (`no-store`, the page turned private), the kept copy is dropped, so no failure can serve it.
#[tokio::test]
async fn a_copy_the_app_stops_allowing_is_dropped() -> TestResult {
    use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
    use bytes::Bytes;
    use ou_frontend_host::ingress::StatusPageMicroCache;
    use std::time::{Duration, Instant};

    let cache = StatusPageMicroCache::default();
    let t0 = Instant::now();
    let key = micro_key("/status-page-api/overview/turned-private");
    let no_store = || {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        );
        headers
    };

    // An answer the App does not allow to be kept never is.
    let never = micro_key("/status-page-api/overview/never-public");
    let private_page = cache
        .get_or_fetch(
            never.clone(),
            false,
            "00000000-private",
            t0,
            app_answers(Ok((
                StatusCode::OK,
                no_store(),
                Bytes::from_static(b"private"),
            ))),
        )
        .await;
    assert_eq!(
        header_of(&private_page, "x-cache-status").as_deref(),
        Some("MISS")
    );
    let not_kept = cache
        .get_or_fetch(
            never,
            false,
            "00000000-down",
            t0,
            app_answers(Err("connection refused".to_string())),
        )
        .await;
    assert_eq!(not_kept.status(), StatusCode::BAD_GATEWAY);

    let first = cache
        .get_or_fetch(
            key.clone(),
            false,
            "00000001-first",
            t0,
            app_answers(keepable("public", 1)),
        )
        .await;
    assert_eq!(header_of(&first, "x-cache-status").as_deref(), Some("MISS"));
    let hit = cache
        .get_or_fetch(
            key.clone(),
            false,
            "00000002-hit",
            t0,
            app_answers(Err("never asked".to_string())),
        )
        .await;
    assert_eq!(header_of(&hit, "x-cache-status").as_deref(), Some("HIT"));
    assert_eq!(
        header_of(&hit, "x-request-id").as_deref(),
        Some("00000002-hit")
    );
    assert_eq!(body_text(hit).await?, "public");

    let later = t0 + Duration::from_secs(2);
    let turned_private = cache
        .get_or_fetch(
            key.clone(),
            false,
            "00000003-private",
            later,
            app_answers(Ok((
                StatusCode::OK,
                no_store(),
                Bytes::from_static(b"private"),
            ))),
        )
        .await;
    assert_eq!(
        header_of(&turned_private, "x-cache-status").as_deref(),
        Some("EXPIRED")
    );
    assert_eq!(body_text(turned_private).await?, "private");

    let down = cache
        .get_or_fetch(
            key,
            false,
            "00000004-down",
            later,
            app_answers(Err("connection refused".to_string())),
        )
        .await;
    assert_eq!(down.status(), StatusCode::BAD_GATEWAY);
    Ok(())
}

/// One refresh per key at a time, never a stale answer while it runs: a request that waited on
/// the refresh is answered with what it kept.
#[tokio::test]
async fn a_request_that_waited_on_a_refresh_is_answered_from_it() -> TestResult {
    use ou_frontend_host::ingress::StatusPageMicroCache;
    use std::time::Instant;
    use tokio::sync::oneshot;

    let cache = StatusPageMicroCache::default();
    let now = Instant::now();
    let key = micro_key("/status-page-api/overview/refreshing");
    let (asked, was_asked) = oneshot::channel::<()>();
    let (release, released) = oneshot::channel::<()>();

    let refreshing =
        cache.get_or_fetch(key.clone(), false, "00000001-refresh", now, || async move {
            let _asked = asked.send(());
            let _released = released.await;
            keepable("refreshed", 60)
        });
    let waiting = async {
        // The refresh holds the key's lock from here until its answer is kept.
        let _was_asked = was_asked.await;
        let waiting = cache.get_or_fetch(
            key.clone(),
            false,
            "00000002-waiting",
            now,
            app_answers(Err("never asked".to_string())),
        );
        let releasing = async move {
            tokio::task::yield_now().await;
            let _sent = release.send(());
        };
        tokio::join!(waiting, releasing).0
    };
    let (refreshed, waited) = tokio::join!(refreshing, waiting);

    assert_eq!(
        header_of(&refreshed, "x-cache-status").as_deref(),
        Some("MISS")
    );
    assert_eq!(header_of(&waited, "x-cache-status").as_deref(), Some("HIT"));
    assert_eq!(
        header_of(&waited, "x-request-id").as_deref(),
        Some("00000002-waiting")
    );
    assert_eq!(body_text(waited).await?, "refreshed");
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

/// A body already encoded, too short, or for a browser that takes no gzip is left as it is.
#[test]
fn a_body_is_gzipped_only_when_nginx_would() {
    use axum::http::{header, HeaderMap, HeaderValue};
    use bytes::Bytes;
    use ou_frontend_host::ingress::maybe_gzip_response_body;

    let long = Bytes::from(vec![b'a'; 2000]);

    let mut encoded = HeaderMap::new();
    encoded.insert(header::CONTENT_ENCODING, HeaderValue::from_static("br"));
    assert_eq!(
        maybe_gzip_response_body(&mut encoded, long.clone(), Some("gzip")),
        long
    );
    assert_eq!(
        encoded.get(header::CONTENT_ENCODING),
        Some(&HeaderValue::from_static("br"))
    );

    let mut short = HeaderMap::new();
    let tiny = Bytes::from_static(b"tiny");
    assert_eq!(
        maybe_gzip_response_body(&mut short, tiny.clone(), Some("gzip")),
        tiny
    );
    assert!(short.is_empty());

    let mut no_gzip = HeaderMap::new();
    assert_eq!(
        maybe_gzip_response_body(&mut no_gzip, long.clone(), Some("br")),
        long
    );
    assert!(no_gzip.is_empty());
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
