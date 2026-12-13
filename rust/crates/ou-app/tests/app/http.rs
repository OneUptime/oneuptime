//! What Node's StartServer puts in front of every route.

use axum::http::{Method, StatusCode};
use axum::response::IntoResponse;
use axum::routing::get as route_get;
use axum::Router;
use ou_app::http::{
    hostname_of, hsts_max_age, is_api_path, is_never_pinned, not_found, not_ready, wrap,
    HttpSettings, DEFAULT_HSTS_MAX_AGE_SECONDS,
};
use ou_config::EnvSource;

use crate::support::{config, get, request, send, TestResult};

#[test]
fn the_settings_are_read_as_node_reads_them() -> TestResult {
    assert_eq!(hsts_max_age(None), DEFAULT_HSTS_MAX_AGE_SECONDS);
    assert_eq!(hsts_max_age(Some(" 120 ")), 120);
    assert_eq!(hsts_max_age(Some("12x")), DEFAULT_HSTS_MAX_AGE_SECONDS);
    assert_eq!(
        hsts_max_age(Some("99999999999999999999999")),
        DEFAULT_HSTS_MAX_AGE_SECONDS
    );
    assert_eq!(hostname_of(""), None);
    assert_eq!(hostname_of("a b"), None);
    assert_eq!(hostname_of("[::1]:80"), Some("[::1]".into()));
    assert_eq!(hostname_of("[::1"), None);
    assert_eq!(hostname_of("Example.COM.:443"), Some("example.com".into()));
    assert_eq!(hostname_of(":80"), None);
    assert!(is_never_pinned("localhost"));
    assert!(is_never_pinned("app.localhost"));
    assert!(is_never_pinned("10.0.0.1"));
    assert!(is_never_pinned("[::1]"));
    assert!(!is_never_pinned("example.com"));
    assert!(is_api_path("/API"));
    assert!(is_api_path("/api/x"));
    assert!(!is_api_path("/apix"));

    let https = EnvSource::from_pairs([
        ("HOST", "oneuptime.example.com"),
        ("HTTP_PROTOCOL", "https"),
        ("HSTS_MAX_AGE_SECONDS", "60"),
    ]);
    let settings = HttpSettings::new(&config(&https)?, &https);
    assert_eq!(settings.hsts, Some(("oneuptime.example.com".into(), 60)));
    let local = EnvSource::from_pairs([("HOST", "localhost"), ("HTTP_PROTOCOL", "https")]);
    assert_eq!(HttpSettings::new(&config(&local)?, &local).hsts, None);
    Ok(())
}

#[tokio::test]
async fn every_answer_carries_node_s_headers() -> TestResult {
    let env = EnvSource::from_pairs([
        ("HOST", "oneuptime.example.com"),
        ("HTTP_PROTOCOL", "https"),
    ]);
    let routes = Router::new()
        .route("/api/plain", route_get(|| async { "plain" }))
        .route(
            "/api/kept",
            route_get(|| async { ([("cache-control", "max-age=5")], "kept") }),
        )
        .route(
            "/api/pragma",
            route_get(|| async { ([("pragma", "custom")], "pragma") }),
        )
        .route("/page", route_get(|| async { "page" }));
    let router = wrap(routes, &HttpSettings::new(&config(&env)?, &env));

    let api = get(&router, "/api/plain", &[("host", "oneuptime.example.com")]).await?;
    assert_eq!(
        api.header("cache-control"),
        "no-store, no-cache, must-revalidate"
    );
    assert_eq!(api.header("pragma"), "no-cache");
    assert_eq!(api.header("expires"), "0");
    assert_eq!(api.header("x-content-type-options"), "nosniff");
    assert_eq!(api.header("strict-transport-security"), "max-age=31536000");
    assert!(!api.header("x-request-id").is_empty());

    let kept = get(
        &router,
        "/api/kept",
        &[("x-request-id", "0123abcd-request")],
    )
    .await?;
    assert_eq!(kept.header("cache-control"), "max-age=5");
    assert_eq!(kept.header("x-request-id"), "0123abcd-request");
    assert_eq!(kept.header("strict-transport-security"), "");
    let pragma = get(&router, "/api/pragma", &[]).await?;
    assert_eq!(pragma.header("pragma"), "custom");
    let page = get(&router, "/page", &[("host", "other.example.com")]).await?;
    assert_eq!(page.header("cache-control"), "");
    assert_eq!(page.header("strict-transport-security"), "");

    let preflight = send(
        &router,
        request(
            Method::OPTIONS,
            "/api/plain",
            &[
                ("origin", "https://a.example.com"),
                ("access-control-request-method", "POST"),
            ],
        )?,
    )
    .await?;
    assert!(!preflight.header("access-control-allow-methods").is_empty());
    Ok(())
}

#[tokio::test]
async fn unrouted_requests_answer_as_node_does() -> TestResult {
    let uri: axum::http::Uri = "/nothing?x=1".parse()?;
    let get_404 = not_found(&Method::GET, &uri);
    assert_eq!(get_404.status(), StatusCode::NOT_FOUND);
    let patch_404 = not_found(&Method::PATCH, &uri);
    assert_eq!(patch_404.status(), StatusCode::NOT_FOUND);
    let starting = not_ready().into_response();
    assert_eq!(starting.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        starting.headers().get("retry-after").map(|v| v.as_bytes()),
        Some(&b"5"[..])
    );
    Ok(())
}
