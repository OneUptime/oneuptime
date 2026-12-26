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
use ou_http_kit::testing::{
    is_behind_a_proxy, run_again, run_behind_a_proxy_set_as, TestCa, TestError, THE_PROXY,
};
use ou_http_kit::{
    pinned_client, send_pinned_request, through_the_outbound_proxy, through_twilios_proxy,
    trusting_only, trusting_process_roots, unanswered_reason, AllowlistEntry, GuardedClient,
    ProxyConfig, ProxySettingError, RetryConfig, SsrfPolicy,
};
use reqwest::Client;
use serde_json::Value;
use tokio::net::TcpListener;
use url::Url;

type TestResult = Result<(), TestError>;
/// Environment variables and what they are set to.
type Settings<'a> = &'a [(&'a str, &'a str)];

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

#[test]
fn outside_the_server_a_name_is_its_domain_and_a_proxy_without_a_scheme_an_http_one() -> TestResult
{
    let env = [
        ("HTTPS_PROXY", "proxy.corp.example:3128"),
        ("ALL_PROXY", "https://proxy.corp.example:3129"),
        (
            "NO_PROXY",
            "name.example .ending.example *.star.example port.example:8443 10.0.0.0/8 fd00::5",
        ),
    ];
    let env = env.map(|(name, value)| (name.to_string(), value.to_string()));
    let to_the_server = ProxyConfig::from_map(&BTreeMap::from(env));
    let outside_it = to_the_server.clone().outside_the_server();
    // Whether the server goes directly, and a program outside it.
    for (url, server, outside) in [
        ("https://name.example/", true, true),
        ("https://oneuptime.name.example/", false, true),
        ("https://oneuptimename.example/", false, false),
        ("https://ending.example/", false, true),
        ("https://oneuptime.ending.example/", true, true),
        ("https://star.example/", false, false),
        ("https://oneuptime.star.example/", true, true),
        ("https://port.example:8443/", true, true),
        ("https://oneuptime.port.example:8443/", false, true),
        ("https://port.example/", false, false),
        ("https://10.1.2.3/", true, true),
        ("https://11.1.2.3/", false, false),
        ("https://[fd00::5]/", true, true),
        ("https://[fd00::6]/", false, false),
    ] {
        let url = Url::parse(url)?;
        let goes_directly =
            |proxies: &ProxyConfig| Ok::<_, TestError>(proxies.proxy_for(&url)?.is_none());
        assert_eq!(
            goes_directly(&to_the_server)?,
            server,
            "the server to {url}"
        );
        assert_eq!(
            goes_directly(&outside_it)?,
            outside,
            "a program outside it to {url}"
        );
    }
    let everything = [
        ("HTTPS_PROXY", "http://proxy.corp.example"),
        ("NO_PROXY", "*"),
    ];
    let everything = everything.map(|(name, value)| (name.to_string(), value.to_string()));
    let everything = ProxyConfig::from_map(&BTreeMap::from(everything)).outside_the_server();
    assert_eq!(
        everything.proxy_for(&Url::parse("https://example.com/")?)?,
        None
    );

    let secure = Url::parse("https://status.example.com/")?;
    let plain = Url::parse("http://status.example.com/")?;
    for (proxies, url, proxy) in [
        (&to_the_server, &secure, "https://proxy.corp.example:3128/"),
        (&outside_it, &secure, "http://proxy.corp.example:3128/"),
        (&outside_it, &plain, "https://proxy.corp.example:3129/"),
    ] {
        assert_eq!(
            proxies.proxy_for(url)?.map(String::from).as_deref(),
            Some(proxy)
        );
    }
    Ok(())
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
            let pinned = pinned_client(Client::builder(), &url, found.clone());
            let own = trusting_process_roots(Client::builder());
            let twilios = through_twilios_proxy(Client::builder());
            for client in [pinned, own, twilios] {
                let error = client.build()?.get(url.clone()).send().await.err();
                let error = error.ok_or("the request was answered")?;
                let words = unanswered_reason(&error, &[]).to_string();
                assert!(words.contains(said) && !words.contains("p4ss"), "{words}");
            }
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

/// Twilio's API, as OneUptime asks it.
const TWILIO: &str = "https://api.twilio.com/2010-04-01/Accounts.json";

/// As Node's `TwilioHttpClient.getProxyFor` had it: Twilio's own client read `HTTP_PROXY`, in
/// capitals, and nothing else.
#[test]
fn twilio_takes_http_proxy_where_it_is_the_only_one_set() -> TestResult {
    let (http, https) = ("http://http.example:3128", "http://https.example:3128");
    let all = "http://all.example:3128";
    let twilio = Url::parse(TWILIO)?;
    let cases: [(Settings<'_>, Option<&str>); 15] = [
        (&[], None),
        (&[("HTTP_PROXY", http)], Some(http)),
        (&[("HTTP_PROXY", http), ("HTTPS_PROXY", https)], Some(https)),
        (&[("HTTP_PROXY", http), ("https_proxy", https)], Some(https)),
        (&[("HTTP_PROXY", http), ("ALL_PROXY", all)], Some(all)),
        (&[("HTTP_PROXY", http), ("HTTPS_PROXY", " ")], Some(http)),
        (
            &[("HTTP_PROXY", http), ("NO_PROXY", "api.twilio.com")],
            None,
        ),
        (
            &[("HTTP_PROXY", http), ("NO_PROXY", "api.twilio.com:443")],
            None,
        ),
        (&[("HTTP_PROXY", http), ("NO_PROXY", ".twilio.com")], None),
        (
            &[
                ("HTTPS_PROXY", https),
                ("HTTP_PROXY", http),
                ("NO_PROXY", "api.twilio.com"),
            ],
            None,
        ),
        // Another port of that host.
        (
            &[("HTTP_PROXY", http), ("NO_PROXY", "api.twilio.com:80")],
            Some(http),
        ),
        // Twilio's client never read the small spelling, which every other request reads first.
        (&[("http_proxy", http)], None),
        (&[("http_proxy", http), ("HTTP_PROXY", " ")], None),
        (&[("http_proxy", http), ("HTTP_PROXY", all)], Some(http)),
        (&[("HTTP_PROXY", "http.example:3128")], Some(http)),
    ];
    for (settings, taken) in cases {
        let env: BTreeMap<String, String> = settings
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect();
        let proxies = ProxyConfig::from_map(&env);
        let taken = taken.map(Url::parse).transpose()?;
        assert_eq!(proxies.proxy_for_twilio(&twilio)?, taken, "{settings:?}");
        // Every other https request goes by HTTPS_PROXY and ALL_PROXY.
        let http_alone = taken.is_some_and(|taken| taken.host_str() == Some("http.example"));
        if http_alone {
            assert_eq!(proxies.proxy_for(&twilio)?, None, "{settings:?}");
        }
    }
    let socks = [("HTTP_PROXY".to_string(), "socks5://proxy:1080".to_string())];
    let refused = ProxyConfig::from_map(&BTreeMap::from(socks)).proxy_for_twilio(&twilio);
    assert_eq!(refused, Err(ProxySettingError::NotHttp));
    Ok(())
}

/// Sends a request to `url` with every client the server makes for itself. Whether it is answered
/// is not asked: the proxy tells whom it was asked for.
async fn ask_with_every_client(url: &str) -> TestResult {
    let ca = TestCa::new("Company Root")?.pem();
    for builder in [
        trusting_process_roots(Client::builder()),
        trusting_only(Client::builder(), ca.as_bytes()),
        through_the_outbound_proxy(Client::builder()),
    ] {
        let _ = builder.build()?.get(url).send().await;
    }
    Ok(())
}

/// Docker Compose hands a container `HTTPS_PROXY` whether it is set or not. A blank one says
/// nothing, and does not hide the `https_proxy` that names the proxy.
#[tokio::test]
async fn a_blank_setting_hides_no_proxy_from_a_client() -> TestResult {
    if is_behind_a_proxy() {
        ask_with_every_client("https://hooks.example.com/").await?;
        return ask_with_every_client("http://hooks.example.com/").await;
    }
    let (asked, _) = run_behind_a_proxy_set_as(
        "outbound_proxy::a_blank_setting_hides_no_proxy_from_a_client",
        &[
            ("HTTPS_PROXY", ""),
            ("https_proxy", THE_PROXY),
            ("HTTP_PROXY", ""),
            ("http_proxy", THE_PROXY),
        ],
    )
    .await?;
    let tunnel = "CONNECT hooks.example.com:443";
    let plain = "GET http://hooks.example.com/";
    assert_eq!(asked, [tunnel, tunnel, tunnel, plain, plain, plain]);
    Ok(())
}

/// Each form of `NO_PROXY` that Node took keeps a client from the proxy, and so does a service of
/// OneUptime's own, which nobody names there.
#[tokio::test]
async fn a_client_goes_directly_where_the_settings_say_so() -> TestResult {
    if is_behind_a_proxy() {
        for host in ["wiki.localhost:9", "127.0.0.1:9", "app.localhost:9"] {
            ask_with_every_client(&format!("http://{host}/")).await?;
        }
        return ask_with_every_client("http://localhost:10/").await;
    }
    let (asked, _) = run_behind_a_proxy_set_as(
        "outbound_proxy::a_client_goes_directly_where_the_settings_say_so",
        &[
            ("HTTP_PROXY", THE_PROXY),
            ("NO_PROXY", "*.localhost 127.0.0.1:9"),
            ("SERVER_APP_HOSTNAME", "app.localhost"),
        ],
    )
    .await?;
    // The proxy runs on this machine, so what is not named is asked of it: `localhost:9` is, as it
    // is `127.0.0.1:9`, and another port is not.
    assert_eq!(asked, ["GET http://localhost:10/"; 3]);
    Ok(())
}

/// The log says once which requests take `HTTP_PROXY`, which go directly, and what to set for all.
#[tokio::test]
async fn the_log_says_once_that_twilio_alone_takes_http_proxy() -> TestResult {
    if is_behind_a_proxy() {
        tracing_subscriber::fmt().with_ansi(false).init();
        for _ in 0..2 {
            let builder = trusting_process_roots(Client::builder());
            let client = through_twilios_proxy(builder).build()?;
            assert!(client.get(TWILIO).send().await.is_err());
            assert!(client.get(TWILIO).send().await.is_err());
        }
        return Ok(());
    }
    let test = "outbound_proxy::the_log_says_once_that_twilio_alone_takes_http_proxy";
    let said = "Every other HTTPS request of this server goes directly. To send them all through a proxy, set HTTPS_PROXY to it too.";
    let (asked, printed) = run_behind_a_proxy_set_as(test, &[("HTTP_PROXY", THE_PROXY)]).await?;
    assert_eq!(asked, ["CONNECT api.twilio.com:443"; 4]);
    assert_eq!(printed.matches(said).count(), 1, "{printed}");
    assert!(!printed.contains("p%40ss"), "{printed}");

    let both = [("HTTP_PROXY", THE_PROXY), ("HTTPS_PROXY", THE_PROXY)];
    let (asked, printed) = run_behind_a_proxy_set_as(test, &both).await?;
    assert_eq!(asked, ["CONNECT api.twilio.com:443"; 4]);
    assert!(!printed.contains(said), "{printed}");
    Ok(())
}
