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
