//! Every request the server's crates send around the outbound proxy is listed here, with why it
//! may go around it (#17553). Where the internet is reached through such a proxy alone, a request
//! that goes directly reaches nobody. So a new one is sent with `send_pinned_request`, or by a
//! client that asks the same rule (`ProxyConfig::proxy_for`), or is listed.

use std::error::Error;

use crate::marks_in_sources::{check_all_are_listed, line_of};

/// The crates whose requests are not the server's.
const NOT_THE_SERVERS: [&str; 5] = [
    // They run beside what they watch, and read the proxy's settings in a way of their own.
    "ou-agent",
    "ou-cli",
    "ou-probe",
    // The rule, and what sends by it.
    "ou-http-kit",
    // Test fixtures.
    "ou-testkit",
];

/// What sends a request around the proxy, or makes a client that does.
const AROUND: [&str; 6] = [
    ".no_proxy()",
    "pinned_client_direct(",
    "send_pinned_request_direct(",
    ".send_direct(",
    ".send_direct_trusting(",
    ".send_direct_trusting_with_decompress(",
];

/// The files that do so, and why.
const ALLOWED: [(&str, &str); 16] = [
    (
        "crates/ou-ai/src/external_mcp/egress.rs",
        "asks the rule itself, and sends directly where there is no proxy for the server",
    ),
    (
        "crates/ou-ai/src/toolbox/backends.rs",
        "OneUptime's own ClickHouse",
    ),
    (
        "crates/ou-app/src/own_telemetry.rs",
        "OneUptime's own telemetry, which has always gone to its collector directly",
    ),
    (
        "crates/ou-code-host/src/hosts/http.rs",
        "Git servers, which the docs say are always reached directly",
    ),
    (
        "crates/ou-db-ch/src/client.rs",
        "OneUptime's own ClickHouse",
    ),
    (
        "crates/ou-domain-platform/src/tool_import/http.rs",
        "a server of a test, in the place of a tool's",
    ),
    (
        "crates/ou-ingress/src/own_telemetry.rs",
        "the ingress's own telemetry, which goes to its collector directly, as the app's does",
    ),
    (
        "crates/ou-notifications/src/aws_credentials/mod.rs",
        "services on this machine, which give the server its AWS role",
    ),
    (
        "crates/ou-ops/src/clickhouse.rs",
        "OneUptime's own ClickHouse",
    ),
    (
        "crates/ou-ops/src/doctor/kubernetes/findings.rs",
        "OneUptime's own address, asked as somebody in its network does",
    ),
    (
        "crates/ou-ops/src/http.rs",
        "requests carrying cluster-key or Authorization headers or targeting a cluster CA bypass outbound proxies to avoid leaking credentials and reach cluster addresses directly",
    ),
    (
        "crates/ou-runbook/src/kubernetes_action.rs",
        "asks the rule itself, and dials the proxy or the cluster",
    ),
    (
        "crates/ou-runbook/src/mcp_http/mod.rs",
        "asks the rule itself, and sends directly where there is no proxy for the server",
    ),
    (
        "crates/ou-sandbox/src/http_bridge.rs",
        "a script's requests, which land on the addresses that were checked and nowhere else",
    ),
    (
        "crates/ou-sip-gateway/src/callbacks.rs",
        "OneUptime's own server",
    ),
    (
        "crates/ou-workflow/src/chat_webhook.rs",
        "a Mattermost server on a private network, which a proxy to the internet does not reach",
    ),
];

#[test]
fn no_request_goes_around_the_proxy_unlisted() -> Result<(), Box<dyn Error>> {
    check_all_are_listed(
        &AROUND,
        &NOT_THE_SERVERS,
        &ALLOWED,
        "these requests go around the outbound proxy. Send them with ou_http_kit::send_pinned_request, or list the file above with why it may.",
    )
}

#[test]
fn a_request_around_the_proxy_is_found() {
    for (code, line) in [
        ("send_pinned_request(&policy)\n", None),
        (
            "fn a() {\n    send_pinned_request_direct(&policy)\n",
            Some(2),
        ),
        (
            "let client = builder\n    .timeout(t)\n    .no_proxy();\n",
            Some(3),
        ),
        ("request.send_direct(&policy, &retry).await\n", Some(1)),
        ("// never .no_proxy()\n", None),
        ("#[cfg(test)]\nmod tests {\n    builder.no_proxy();\n", None),
        (
            "#[cfg(test)]\nmod tests;\n\nfn a() {\n    builder.no_proxy();\n",
            Some(5),
        ),
    ] {
        assert_eq!(line_of(&AROUND, code), line, "{code}");
    }
}
