//! Every request the server's crates send around the outbound proxy is listed here, with why it
//! may go around it (#17553). Where the internet is reached through such a proxy alone, a request
//! that goes directly reaches nobody. So a new one is sent with `send_pinned_request`, or by a
//! client that asks the same rule (`ProxyConfig::proxy_for`), or is listed.

use std::error::Error;
use std::path::{Path, PathBuf};

use crate::app_clients_trust_process_roots::rust_files;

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
const AROUND: [&str; 5] = [
    ".no_proxy()",
    "pinned_client_direct(",
    "send_pinned_request_direct(",
    ".send_direct(",
    ".send_direct_trusting(",
];

/// The files that do so, and why.
const ALLOWED: [(&str, &str); 15] = [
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

/// The first line of the file `text` that goes around the proxy.
fn goes_around(text: &str) -> Option<usize> {
    let is_in = |code: &str| AROUND.iter().any(|around| code.contains(around));
    if !is_in(text) {
        return None;
    }
    let mut before = "";
    for (at, line) in text.lines().enumerate() {
        // A file ends with its tests, which reach servers of their own.
        if before.trim() == "#[cfg(test)]" && line.contains("mod ") && line.ends_with('{') {
            return None;
        }
        // What a comment says is not code.
        if is_in(line.split("//").next().unwrap_or_default()) {
            return Some(at + 1);
        }
        before = line;
    }
    None
}

/// Whether a file under `src` holds nothing but tests.
fn is_a_test(file: &Path) -> bool {
    file.components().any(|part| {
        let name = part.as_os_str().to_string_lossy();
        matches!(name.as_ref(), "tests" | "tests.rs") || name.ends_with("_tests.rs")
    })
}

#[test]
fn no_request_goes_around_the_proxy_unlisted() -> Result<(), Box<dyn Error>> {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut found = Vec::new();
    for top in ["crates", "bins", "../ee/Rust"] {
        let top = workspace.join(top);
        // The Enterprise crates are not in every checkout.
        if !top.is_dir() {
            continue;
        }
        for entry in std::fs::read_dir(top)? {
            let entry = entry?;
            let src = entry.path().join("src");
            let is_the_servers = !NOT_THE_SERVERS
                .iter()
                .any(|name| entry.file_name() == *name);
            if !is_the_servers || !src.is_dir() {
                continue;
            }
            let mut files: Vec<PathBuf> = Vec::new();
            rust_files(&src, &mut files)?;
            for file in files {
                let place = file.strip_prefix(&workspace)?;
                if is_a_test(place) {
                    continue;
                }
                if let Some(line) = goes_around(&std::fs::read_to_string(&file)?) {
                    found.push((place.to_string_lossy().replace('\\', "/"), line));
                }
            }
        }
    }
    found.sort();
    let is_allowed = |place: &str| ALLOWED.iter().any(|(allowed, _)| *allowed == place);
    let unlisted: Vec<String> = found
        .iter()
        .filter(|(place, _)| !is_allowed(place))
        .map(|(place, line)| format!("{place}:{line}"))
        .collect();
    assert!(
        unlisted.is_empty(),
        "requests that go around the outbound proxy: {unlisted:?}. Send them with ou_http_kit::send_pinned_request, or list the file above with why it may."
    );
    let gone: Vec<&str> = ALLOWED
        .iter()
        .map(|(allowed, _)| *allowed)
        .filter(|allowed| !found.iter().any(|(place, _)| place == allowed))
        .collect();
    assert!(gone.is_empty(), "listed for nothing: {gone:?}");
    Ok(())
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
        assert_eq!(goes_around(code), line, "{code}");
    }
}
