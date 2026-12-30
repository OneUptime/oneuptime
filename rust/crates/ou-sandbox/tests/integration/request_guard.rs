//! A request to a private address is refused in VMHttpBridge's words, and a
//! run says whether it returned anything. Every expectation here is what
//! Node's VMRunner answered with the Runner's policies.

use async_trait::async_trait;
use axum::{http::Method, Router};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_sandbox::{
    DnsLookup, HttpBridge, PinnedHttpBridge, SandboxError, SandboxOptions, SandboxRunner,
    TokioDnsLookup,
};
use serde_json::{json, Value};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use tokio::net::TcpListener;

/// Names standing in for ones public DNS gives a private answer.
#[derive(Debug)]
struct NamedDns;

#[async_trait]
impl DnsLookup for NamedDns {
    async fn lookup(&self, host: &str, _port: u16) -> Result<Vec<IpAddr>, SandboxError> {
        match host {
            "loop.example" => Ok(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
            "private.example" => Ok(vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1))]),
            "empty.example" => Ok(Vec::new()),
            _ => Err(SandboxError::HttpError(format!("{host} does not resolve"))),
        }
    }
}

/// DNS that gives every name a public address.
#[derive(Debug)]
struct PublicDns;

#[async_trait]
impl DnsLookup for PublicDns {
    async fn lookup(&self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, SandboxError> {
        Ok(vec![IpAddr::V4(Ipv4Addr::new(93, 184, 215, 14))])
    }
}

const GLOBAL_RUNNER_HINT: &str = " Global Runners reach the internet only, and so do JavaScript steps on your own Runners. Use a Bash step on one of your own Runners to call an address on your network.";
const OWN_RUNNER_HINT: &str = " A JavaScript step reaches public addresses only. Use a Bash step to call an address on this Runner's network.";

const EVERY_TARGET: &str = "const out = [];
    for (const url of ['http://10.0.0.1/', 'http://127.0.0.1/', 'http://169.254.169.254/latest', 'http://localhost/', 'http://loop.example/', 'http://private.example/', 'http://nowhere.example/', 'http://[::1]/', 'http://[fd00::1]/', 'http://192.168.1.1:8080/x', 'http://empty.example/']) {
      try { await axios.get(url, { timeout: 2000 }); out.push('sent'); } catch (e) { out.push(e.name + ': ' + e.message); }
    }
    return out;";

async fn refusals(opaque_errors: bool, hint: &str) -> Value {
    let policy = SsrfPolicy {
        opaque_errors,
        ..SsrfPolicy::default()
    };
    let bridge: Arc<dyn HttpBridge> = Arc::new(
        PinnedHttpBridge::with_dns(policy, Arc::new(NamedDns)).with_private_network_hint(hint),
    );
    let result = SandboxRunner::new()
        .run_code(
            EVERY_TARGET,
            SandboxOptions {
                http_bridge: Some(bridge),
                ..SandboxOptions::default()
            },
        )
        .await;
    assert_eq!(result.script_error, None, "{result:?}");
    result.return_value.into()
}

const LOCAL: &str =
    "Error: Request URL points to a private, loopback, or link-local address and is not allowed.";

#[tokio::test]
async fn a_global_runner_keeps_dns_answers_out_of_its_refusals() {
    let private = format!(
        "Error: Request URL points to a private network address and is not allowed.{GLOBAL_RUNNER_HINT}"
    );
    let unreached = "Error: Request URL could not be reached.";
    assert_eq!(
        refusals(true, GLOBAL_RUNNER_HINT).await,
        json!([
            private, LOCAL, LOCAL, LOCAL, unreached, unreached, unreached, LOCAL, private, private,
            unreached
        ])
    );
}

#[tokio::test]
async fn an_own_runner_says_what_dns_answered() {
    let private = format!(
        "Error: Request URL points to a private network address and is not allowed.{OWN_RUNNER_HINT}"
    );
    assert_eq!(
        refusals(false, OWN_RUNNER_HINT).await,
        json!([
            private,
            LOCAL,
            LOCAL,
            LOCAL,
            "Error: Request URL resolves to a private, loopback, or link-local address and is not allowed.",
            format!("Error: Request URL resolves to a private network address and is not allowed.{OWN_RUNNER_HINT}"),
            "Error: Request URL hostname could not be resolved via DNS.",
            LOCAL,
            private,
            private,
            "Error: Request URL hostname could not be resolved via DNS.",
        ])
    );
}

/// The addresses and names of a Kubernetes cluster's own services are refused as they are
/// written, whatever DNS says of a name.
#[tokio::test]
async fn a_script_reaches_no_service_of_a_cluster() {
    let bridge: Arc<dyn HttpBridge> = Arc::new(PinnedHttpBridge::with_dns(
        SsrfPolicy::default(),
        Arc::new(PublicDns),
    ));
    let targets = [
        "https://34.118.224.1/healthz",
        "http://34.118.234.15:9009/ping",
        "https://kubernetes.default.svc/healthz",
        "http://oneuptime-clickhouse.default.svc.cluster.local:9009/ping",
        "http://oneuptime-clickhouse:9009/ping",
    ];
    for target in targets {
        let result = SandboxRunner::new()
            .run_code(
                &format!("return await axios.get('{target}', {{ timeout: 2000 }});"),
                SandboxOptions {
                    http_bridge: Some(Arc::clone(&bridge)),
                    ..SandboxOptions::default()
                },
            )
            .await;
        let refused = "Request URL points to a private network address and is not allowed.";
        assert_eq!(result.script_error.as_deref(), Some(refused), "{target}");
    }
}

#[tokio::test]
async fn the_default_bridge_ends_its_refusal_with_the_callers_hint() {
    let run = |hint: &str| {
        let options = SandboxOptions {
            private_network_hint: hint.to_string(),
            ..SandboxOptions::default()
        };
        async move {
            SandboxRunner::new()
                .run_code("await axios.get('http://10.0.0.1/');", options)
                .await
        }
    };
    let refused = "Request URL points to a private network address and is not allowed.";
    assert_eq!(run("").await.script_error.as_deref(), Some(refused));
    assert_eq!(
        run(OWN_RUNNER_HINT).await.script_error,
        Some(format!("{refused}{OWN_RUNNER_HINT}"))
    );
}

#[tokio::test]
async fn a_run_says_whether_it_returned_a_value() {
    for (code, returned, value) in [
        ("return null;", true, Value::Null),
        ("return 'x';", true, json!("x")),
        ("return undefined;", false, Value::Null),
        ("console.log('x');", false, Value::Null),
        ("return () => 1;", false, Value::Null),
        ("throw new Error('no');", false, Value::Null),
    ] {
        let result = SandboxRunner::new()
            .run_code(code, SandboxOptions::default())
            .await;
        assert_eq!(result.has_return_value, returned, "{code}");
        assert_eq!(result.return_value, value, "{code}");
    }
}

const NOT_VALID: &str =
    "Request URL is not a valid URL. Use the full address, such as https://example.com.";
const NO_HOST: &str = "Request URL must include a host.";
const NOT_ABSOLUTE: &str = "Request URL must be an absolute http or https URL.";

/// What VMRunner says of a URL it cannot read, before it asks DNS: one with
/// no host, one OneUptime's URL parser refuses (`Hostname.isValid`: names of
/// letters, digits, `_` and inner `-` up to 63 long, a port of up to five
/// digits, userinfo without delimiters) or WHATWG's does, and one that is no
/// absolute http(s) URL. NamedDns would fail any name these reach it with.
#[tokio::test]
async fn a_url_vmrunner_cannot_read_is_refused_in_its_words() {
    let long_label = format!("http://{}.example/", "a".repeat(64));
    // Labels of 63, but more than 512 characters in all.
    let long_host = format!("http://{}/", vec!["a".repeat(63); 9].join("."));
    let long_authority = format!("http://u:p@{}:8080/", vec!["a".repeat(63); 8].join("."));
    let cases = [
        ("http://", NO_HOST),
        ("http:///path", NO_HOST),
        ("http://exa mple.com/", NOT_VALID),
        ("http://[::1", NOT_VALID),
        ("https://user@/x", NOT_VALID),
        ("http://:80/", NOT_VALID),
        ("http://a..b/", NOT_VALID),
        ("http://-a.com/", NOT_VALID),
        ("http://a-.com/", NOT_VALID),
        ("http://a.com:/", NOT_VALID),
        ("http://münchen.example/", NOT_VALID),
        ("http://a.example../", NOT_VALID),
        ("http://.a.example/", NOT_VALID),
        ("http://u ser@example.com/", NOT_VALID),
        ("http://u[s]er@example.com/", NOT_VALID),
        (long_label.as_str(), NOT_VALID),
        ("http://%zz/", NOT_VALID),
        ("http://exa%20mple.com/", NOT_VALID),
        ("http://example.com:99999/", NOT_VALID),
        ("http://example.com:123456/", NOT_VALID),
        ("http://example.com:abc/", NOT_VALID),
        ("http://[zz]/", NOT_VALID),
        ("http://[::1]]/", NOT_VALID),
        ("http://1::2::3/", NOT_VALID),
        (long_host.as_str(), NOT_VALID),
        (long_authority.as_str(), NOT_VALID),
        ("ftp://example.com/", NOT_ABSOLUTE),
        ("/relative", NOT_ABSOLUTE),
        ("", NOT_ABSOLUTE),
    ];
    let bridge: Arc<dyn HttpBridge> = Arc::new(PinnedHttpBridge::with_dns(
        SsrfPolicy::default(),
        Arc::new(NamedDns),
    ));
    for (url, message) in cases {
        let result = SandboxRunner::new()
            .run_code(
                &format!(
                    "try {{ await axios.get({}); return 'sent'; }} catch (e) {{ return e.message; }}",
                    json!(url)
                ),
                SandboxOptions {
                    http_bridge: Some(Arc::clone(&bridge)),
                    ..SandboxOptions::default()
                },
            )
            .await;
        assert_eq!(result.return_value, json!(message), "{url}");
    }

    // A base URL's one or two trailing slashes give way to the path's:
    // `http://` and `/x` make `http:/x`.
    let result = SandboxRunner::new()
        .run_code(
            "const out = [];
             for (const config of [{ baseURL: 5 }, { baseURL: 'http://a..b//' }, { baseURL: 'http://' }]) {
               try { await axios.get('/x', config); out.push('sent'); } catch (e) { out.push(e.message); }
             }
             try { await axios.request({}); } catch (e) { out.push(e.message); }
             return out;",
            SandboxOptions {
                http_bridge: Some(bridge),
                ..SandboxOptions::default()
            },
        )
        .await;
    assert_eq!(
        result.return_value,
        json!([NOT_ABSOLUTE, NOT_VALID, NOT_ABSOLUTE, NOT_ABSOLUTE])
    );
}

/// A server on this machine that answers with the method it was asked with.
async fn method_echo() -> Result<(u16, tokio::task::JoinHandle<()>), std::io::Error> {
    let app = Router::new().fallback(|method: Method| async move { method.to_string() });
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((port, server))
}

/// An allowlisted address is reached as an address in the URL and as what
/// a name resolves to. The method goes out as axios reads it, and is held
/// to what an HTTP token may be once the target is allowed, in Node's
/// words; a private target is refused before a method is looked at, and a
/// port nothing listens on refuses the connection. Every answer is
/// VMRunner's.
#[tokio::test]
async fn an_allowlisted_address_is_reached_by_the_method_axios_reads() -> Result<(), std::io::Error>
{
    let (port, server) = method_echo().await?;
    let closed = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let closed_port = closed.local_addr()?.port();
    drop(closed);
    let policy = SsrfPolicy {
        allowlist: vec![AllowlistEntry::Ipv4Cidr(u32::from(Ipv4Addr::LOCALHOST), 32)],
        ..SsrfPolicy::default()
    };
    let bridge: Arc<dyn HttpBridge> =
        Arc::new(PinnedHttpBridge::with_dns(policy, Arc::new(NamedDns)));
    let result = SandboxRunner::new()
        .run_code(
            &format!(
                "const base = 'http://127.0.0.1:{port}/';
                 const out = [];
                 const t = async (label, f) => {{ try {{ const r = await f(); out.push([label, r.status, r.data]); }} catch (e) {{ out.push([label, e.message]); }} }};
                 await t('address', () => axios.get(base));
                 await t('name', () => axios.get('http://loop.example:{port}/'));
                 await t('BAD METHOD', () => axios.request({{ url: base, method: 'BAD METHOD' }}));
                 await t('gét', () => axios.request({{ url: base, method: 'gét' }}));
                 await t('PROPFIND', () => axios.request({{ url: base, method: 'PROPFIND' }}));
                 await t('5', () => axios.request({{ url: base, method: 5 }}));
                 await t('empty', () => axios.request({{ url: base, method: '' }}));
                 await t('null', () => axios.request({{ url: base, method: null }}));
                 await t('head', () => axios.request({{ url: base, method: 'head' }}));
                 await t('options', () => axios.request({{ url: base, method: 'options' }}));
                 await t('Delete', () => axios.request({{ url: base, method: 'Delete' }}));
                 await t('private first', () => axios.request({{ url: 'http://10.0.0.1/', method: 'BAD METHOD' }}));
                 await t('closed', () => axios.get('http://127.0.0.1:{closed_port}/'));
                 return out;"
            ),
            SandboxOptions {
                http_bridge: Some(bridge),
                ..SandboxOptions::default()
            },
        )
        .await;
    server.abort();
    assert_eq!(result.script_error, None, "{result:?}");
    assert_eq!(
        result.return_value,
        json!([
            ["address", 200, "GET"],
            ["name", 200, "GET"],
            ["BAD METHOD", "Method must be a valid HTTP token [\"BAD METHOD\"]"],
            ["gét", "Method must be a valid HTTP token [\"GÉT\"]"],
            ["PROPFIND", 200, "PROPFIND"],
            ["5", "(utils$1.getSafeProp(...) || utils$1.getSafeProp(...) || \"get\").toLowerCase is not a function"],
            ["empty", 200, "GET"],
            ["null", 200, "GET"],
            ["head", 200, ""],
            ["options", 200, "OPTIONS"],
            ["Delete", 200, "DELETE"],
            ["private first", "Request URL points to a private network address and is not allowed."],
            ["closed", format!("connect ECONNREFUSED 127.0.0.1:{closed_port}")]
        ])
    );
    Ok(())
}

/// The system resolver answers for a name the machine knows, with nothing
/// but loopback addresses for `localhost`, and fails for a name no resolver
/// can be asked about.
#[tokio::test]
async fn the_system_resolver_answers_and_fails() -> Result<(), SandboxError> {
    let local = TokioDnsLookup.lookup("localhost", 80).await?;
    assert!(
        !local.is_empty() && local.iter().all(IpAddr::is_loopback),
        "{local:?}"
    );
    let refused = TokioDnsLookup.lookup("bad\0name", 80).await;
    assert!(
        matches!(&refused, Err(SandboxError::HttpError(message)) if message.starts_with("DNS resolution failed for bad\0name: ")),
        "{refused:?}"
    );
    Ok(())
}
