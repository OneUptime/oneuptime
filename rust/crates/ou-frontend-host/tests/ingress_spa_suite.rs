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
async fn body_text(response: axum::response::Response) -> Result<String, Box<dyn std::error::Error>> {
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
