//! Whether a request goes through the outbound proxy, and which one (#17203).
//!
//! fixtures/outbound_proxy_parity.json holds what Node's `OutboundProxyAgents.getProxyFor`
//! answered for every case of its own test (`OutboundProxyParity.test.ts`): each value of
//! `NO_PROXY` and each way to name a proxy, on every URL. A digit is one of the case's `answers`,
//! and "-" a request that goes directly.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use http::{HeaderMap, Method};
use ou_http_kit::proxy::is_this_machine;
use ou_http_kit::testing::{run_again, TestError};
use ou_http_kit::{
    pinned_client, send_pinned_request, unanswered_reason, AllowlistEntry, GuardedClient,
    ProxyConfig, RetryConfig, SsrfPolicy,
};
use serde_json::Value;
use tokio::net::TcpListener;
use url::Url;

type TestResult = Result<(), TestError>;

/// Docker Compose's settings (`config.env`), and two of the kinds an operator writes.
const COMPOSE: [(&str, &str); 9] = [
    ("SERVER_APP_HOSTNAME", "App."),
    ("SERVER_HOME_HOSTNAME", "home"),
    ("DATABASE_HOST", "postgres"),
    ("DATABASE_READ_REPLICA_HOST", "[fd00::5]:5432"),
    ("CLICKHOUSE_HOST", "clickhouse"),
    ("CLICKHOUSE_READ_HOST", "10.20.0.7:8123"),
    (
        "VALKEY_HOST",
        "sentinel-0.valkey:26379, sentinel-1.valkey:26379",
    ),
    ("REDIS_HOST", "  "),
    ("TELEMETRY_WRITER_URL", "http://telemetry-writer:3403"),
];

/// The proxies `settings` name, with one on another machine for every request.
fn behind_a_proxy(settings: &[(&str, &str)]) -> ProxyConfig {
    let proxy = [
        ("HTTP_PROXY", "http://proxy.corp.example:3128"),
        ("HTTPS_PROXY", "http://proxy.corp.example:3128"),
    ];
    let env: BTreeMap<String, String> = proxy
        .iter()
        .chain(settings)
        .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
        .collect();
    ProxyConfig::from_map(&env)
}

#[test]
fn a_request_goes_the_way_nodes_goes() -> TestResult {
    let node: Value = serde_json::from_str(include_str!("../fixtures/outbound_proxy_parity.json"))?;
    let urls: Vec<String> = serde_json::from_value(node["urls"].clone())?;
    let urls: Vec<Url> = urls
        .iter()
        .map(|url| Url::parse(url))
        .collect::<Result<_, _>>()?;
    let cases = node["cases"].as_array().ok_or("no cases")?;
    let mut compared = 0;
    let mut differing = Vec::new();
    for case in cases {
        let env: BTreeMap<String, String> = serde_json::from_value(case["env"].clone())?;
        let answers: Vec<String> = serde_json::from_value(case["answers"].clone())?;
        let by_url = case["byUrl"].as_str().ok_or("no answers")?;
        let proxies = ProxyConfig::from_map(&env);
        for (url, answer) in urls.iter().zip(by_url.chars()) {
            let nodes = answer
                .to_digit(10)
                .and_then(|index| answers.get(index as usize));
            let ours = match proxies.proxy_for(url) {
                Ok(proxy) => proxy.map(String::from),
                Err(problem) => Some(problem.to_string()),
            };
            compared += 1;
            if ours.as_ref() != nodes {
                differing.push(format!("{env:?} {url}: {ours:?}, Node's {nodes:?}"));
            }
        }
    }
    assert!(differing.is_empty(), "{differing:#?}");
    assert_eq!((cases.len(), compared), (93, 93 * 192));
    Ok(())
}

#[test]
fn oneuptimes_own_services_are_reached_directly_whatever_no_proxy_says() -> TestResult {
    let on_compose = behind_a_proxy(&COMPOSE);
    assert_eq!(
        on_compose.own_services.hosts,
        [
            "app",
            "home",
            "postgres",
            "fd00::5",
            "clickhouse",
            "10.20.0.7",
            "sentinel-0.valkey",
            "sentinel-1.valkey",
            "telemetry-writer",
        ]
    );
    // The Helm chart's names, on a cluster whose domain is not cluster.local.
    let on_a_cluster = behind_a_proxy(&[
        (
            "SERVER_APP_HOSTNAME",
            "oneuptime-app.monitoring.svc.k8s.corp.example",
        ),
        (
            "DATABASE_HOST",
            "oneuptime-postgresql.monitoring.svc.k8s.corp.example",
        ),
    ]);
    assert_eq!(
        on_a_cluster.own_services.suffixes,
        [".svc", ".svc.cluster.local", ".svc.k8s.corp.example"]
    );
    for (proxies, url, is_direct) in [
        (
            &on_compose,
            "http://app:3002/api/notification/email/send",
            true,
        ),
        (&on_compose, "http://home:1444/", true),
        (&on_compose, "http://telemetry-writer:3403/logs", true),
        (&on_compose, "http://clickhouse:8123/ping", true),
        (&on_compose, "http://[fd00::5]:5432/", true),
        (&on_compose, "http://oneuptime-app.default.svc:3002/", true),
        (&on_compose, "https://kubernetes.default.svc/api", true),
        (&on_compose, "http://localhost:3002/", true),
        (&on_compose, "https://app.example.com/", false),
        (&on_compose, "https://svc.example.com/", false),
        (&on_compose, "https://hooks.example.com/services/T/B", false),
        (
            &on_a_cluster,
            "http://oneuptime-telemetry-writer.monitoring.svc.k8s.corp.example:3403/",
            true,
        ),
        (&on_a_cluster, "https://status.k8s.corp.example/", false),
    ] {
        let way = proxies.proxy_for(&Url::parse(url)?)?;
        assert_eq!(way.is_none(), is_direct, "{url}: {way:?}");
    }
    // Neither a blank setting nor one that is no URL names a service.
    let unset = behind_a_proxy(&[
        ("SERVER_APP_HOSTNAME", "  "),
        ("TELEMETRY_WRITER_URL", "not a url"),
    ]);
    assert!(unset.own_services.hosts.is_empty());
    Ok(())
}

#[test]
fn this_machine_is_known_by_its_names_and_addresses() {
    for host in [
        "localhost",
        "LOCALHOST.",
        "app.localhost",
        "127.0.0.1",
        "127.255.255.254",
        "0.0.0.0",
        "::1",
        "[::1]",
        "::",
        "::ffff:7f00:1",
    ] {
        assert!(is_this_machine(host), "{host}");
    }
    for host in [
        "10.0.0.5",
        "128.0.0.1",
        "::ffff:a00:1",
        "fd00::5",
        "example.com",
        "localhost.example.com",
        "127.0.0.1.nip.io",
        "",
    ] {
        assert!(!is_this_machine(host), "{host}");
    }
}

/// Set in the child: the port of the server nobody may reach.
const CHILD_TARGET_PORT: &str = "OU_HTTP_KIT_UNUSABLE_PROXY_CHILD_TARGET_PORT";

#[tokio::test]
async fn a_request_whose_proxy_cannot_be_used_goes_nowhere_and_says_so() -> TestResult {
    if let Ok(port) = std::env::var(CHILD_TARGET_PORT) {
        let said = "The outbound proxy set in HTTPS_PROXY, HTTP_PROXY or ALL_PROXY is not an http or https proxy.";
        let url = Url::parse(&format!("http://pinned.test:{port}/"))?;
        let found = vec![IpAddr::V4(Ipv4Addr::LOCALHOST)];
        let policy = SsrfPolicy {
            allow_private_networks: true,
            allowlist: vec![AllowlistEntry::ExactHost("pinned.test".to_string())],
            ..SsrfPolicy::default()
        };
        let retry = RetryConfig {
            max_attempts: 1,
            ..RetryConfig::default()
        };
        let sent = send_pinned_request(
            &policy,
            &retry,
            Method::GET,
            url.as_str(),
            found.clone(),
            HeaderMap::new(),
            None,
        )
        .await;
        let error = sent.err().ok_or("the request was answered")?;
        assert!(error.to_string().contains(said), "{error}");

        for url in [url.clone(), Url::parse("http://192.0.2.7/")?] {
            let client = pinned_client(reqwest::Client::builder(), &url, found.clone()).build()?;
            let error = client.get(url).send().await.err();
            let error = error.ok_or("the request was answered")?;
            let words = unanswered_reason(&error, &[]).to_string();
            assert!(words.contains(said) && !words.contains("p4ss"), "{words}");
        }

        let kept_open =
            GuardedClient::new(policy, ProxyConfig::of_process(), Duration::from_secs(5))?;
        let sent = kept_open
            .send(Method::GET, url, HeaderMap::new(), bytes::Bytes::new())
            .await;
        let error = sent.err().ok_or("the request was answered")?;
        assert_eq!(error.to_string(), said);
        assert!(!error.is_worth_another_try());
        return Ok(());
    }
    let target = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = target.local_addr()?.port().to_string();
    let reached = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&reached);
    let counting = tokio::spawn(async move {
        while target.accept().await.is_ok() {
            counted.fetch_add(1, Ordering::SeqCst);
        }
    });
    run_again(
        "outbound_proxy::a_request_whose_proxy_cannot_be_used_goes_nowhere_and_says_so",
        &[
            (CHILD_TARGET_PORT, port.clone().into()),
            (
                "ALL_PROXY",
                format!("socks5://user:p4ss@127.0.0.1:{port}").into(),
            ),
        ],
        &[
            "HTTP_PROXY",
            "http_proxy",
            "HTTPS_PROXY",
            "https_proxy",
            "all_proxy",
            "NO_PROXY",
            "no_proxy",
        ],
    )
    .await?;
    counting.abort();
    assert_eq!(reached.load(Ordering::SeqCst), 0);
    Ok(())
}
