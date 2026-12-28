//! What other services are asked goes through the outbound proxy the environment names, and
//! directly to a host in `NO_PROXY` (#17553). Each test runs itself again as a child process
//! behind such a proxy, which then tells what it was asked for. The sign-in to Zoom, Google Meet
//! and Microsoft Teams has its own in [`crate::video_call_oauth`].

use crate::dashboards_integrations::{fixed_provider_json_call, pinned_json_call};
use crate::live_data_source::LiveDataSourceExecutor;
use crate::security_detection::http_get_text;
use crate::slack_connect::SlackConnectApp;
use crate::state::{DataSourceExecutor as _, DataSourceRecord};
use crate::teams_connect::TeamsConnectApp;
use crate::tool_import::http::{CatalogTransport, HttpRequest, ToolImportTransport};
use crate::video_call_oauth::{LiveVideoCallOAuthProvider, VideoCallOAuthConfig};
use axum::http::{HeaderMap, Method};
use axum::routing::any;
use axum::{Json, Router};
use ou_config::EnvSource;
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use ou_http_kit::testing::{is_behind_a_proxy, run_behind_a_proxy, TestError};
use ou_notifications::webhook_target::MATTERMOST_SERVER_ADDRESS;
use serde_json::{json, Value};
use std::future::IntoFuture;
use tokio::net::TcpListener;

type TestResult = Result<(), TestError>;

/// An address on the internet, which no test reaches itself.
const OUTSIDE: &str = "93.184.216.34";
/// An address that is refused where the server may not connect to its own network.
const PRIVATE: &str = "10.0.0.5";

/// What `test` asked the proxy for, with this machine in `NO_PROXY`.
async fn asked_by(test: &str) -> Result<Vec<String>, TestError> {
    run_behind_a_proxy(&format!("behind_a_proxy_tests::{test}"), "127.0.0.1").await
}

/// A server on this machine that answers every request with `answer`: its address.
async fn server(answer: Value) -> std::io::Result<String> {
    let app = Router::new().fallback(any(|| async move { Json(answer) }));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = format!("http://{}", listener.local_addr()?);
    tokio::spawn(axum::serve(listener, app).into_future());
    Ok(address)
}

/// The policy of a server that may connect to its own network, and to this machine, which has to
/// be named for that.
fn own_network_allowed() -> SsrfPolicy {
    SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    }
}

/// What is said of a request over https: the test's proxy opens no connection for one.
fn refused() -> String {
    format!("HTTP request failed: The outbound proxy did not open a connection to {OUTSIDE}:443: it answered 502 Bad Gateway. The request was not sent. Ask whoever runs this OneUptime server to let the proxy reach that host.")
}

#[tokio::test]
async fn a_data_source_is_asked_through_the_proxy() -> TestResult {
    let kinds = ["Prometheus", "Loki", "Elasticsearch", "RestApi"];
    if is_behind_a_proxy() {
        let near = server(json!({ "status": "success", "data": {} })).await?;
        for kind in kinds {
            let at = |endpoint: String| DataSourceRecord {
                endpoint,
                data_source_type: kind.to_string(),
                ..DataSourceRecord::default()
            };
            let allowed = LiveDataSourceExecutor::new(None, own_network_allowed());
            assert_eq!(
                allowed
                    .test_connection(&at(format!("https://{OUTSIDE}")))
                    .await,
                Err(format!("Data source request failed: {}", refused())),
                "{kind}"
            );
            allowed.test_connection(&at(near.clone())).await?;

            let private = at(format!("http://{PRIVATE}:9090"));
            let strict = LiveDataSourceExecutor::new(None, SsrfPolicy::default());
            assert!(strict.test_connection(&private).await.is_err(), "{kind}");
        }
        return Ok(());
    }
    let asked = asked_by("a_data_source_is_asked_through_the_proxy").await?;
    assert_eq!(asked, kinds.map(|_| format!("CONNECT {OUTSIDE}:443")));
    Ok(())
}

/// The requests of all workspace connections go this way: Mattermost's, Matrix's, Slack's and
/// Microsoft Teams'.
#[tokio::test]
async fn a_workspaces_server_is_asked_through_the_proxy() -> TestResult {
    if is_behind_a_proxy() {
        let ask = |policy: SsrfPolicy, server: String| async move {
            let url = format!("{server}/api/v4/users/me");
            let called = MATTERMOST_SERVER_ADDRESS;
            let asked = pinned_json_call(&policy, called, Method::GET, &url, None, None, None);
            asked
                .await
                .map(|(status, answer)| (status.as_u16(), answer))
        };
        assert_eq!(
            ask(SsrfPolicy::default(), format!("https://{OUTSIDE}")).await,
            Err(refused())
        );
        // The proxy's own answer.
        assert_eq!(
            ask(SsrfPolicy::default(), format!("http://{OUTSIDE}")).await,
            Ok((200, json!({})))
        );
        let me = json!({ "id": "bot-1" });
        let near = server(me.clone()).await?;
        assert_eq!(ask(own_network_allowed(), near).await, Ok((200, me)));
        let private = format!("http://{PRIVATE}:8065");
        assert!(ask(SsrfPolicy::default(), private).await.is_err());
        return Ok(());
    }
    assert_eq!(
        asked_by("a_workspaces_server_is_asked_through_the_proxy").await?,
        [
            format!("CONNECT {OUTSIDE}:443"),
            format!("GET http://{OUTSIDE}/api/v4/users/me"),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_list_of_an_edges_ranges_is_read_through_the_proxy() -> TestResult {
    if is_behind_a_proxy() {
        let list = format!("https://{OUTSIDE}/ips-v4");
        assert_eq!(
            http_get_text(&SsrfPolicy::default(), &list, None).await,
            Err(format!("HTTP GET `{list}` failed: {}", refused()))
        );
        let near = server(json!("104.16.0.0/13")).await?;
        assert_eq!(
            http_get_text(&own_network_allowed(), &near, None).await?,
            "\"104.16.0.0/13\""
        );
        let private = format!("http://{PRIVATE}/ips-v4");
        assert!(http_get_text(&SsrfPolicy::default(), &private, None)
            .await
            .is_err());
        return Ok(());
    }
    let asked = asked_by("a_list_of_an_edges_ranges_is_read_through_the_proxy").await?;
    assert_eq!(asked, [format!("CONNECT {OUTSIDE}:443")]);
    Ok(())
}

/// #21680: fixed cloud hosts (Slack, Microsoft Teams, Zoom/Google Meet/Teams video call OAuth,
/// and cloud tool imports) reach the outbound proxy even when local DNS cannot resolve public
/// hostnames, while keeping private/forbidden address checks strict without a proxy.
#[tokio::test]
async fn fixed_cloud_providers_and_tool_import_ask_the_proxy_without_local_dns() -> TestResult {
    const SLACK_HOST: &str = "slack.unresolvable.invalid";
    const MS_HOST: &str = "login.unresolvable.invalid";
    const ZOOM_HOST: &str = "zoom.unresolvable.invalid";
    const IMPORT_HOST: &str = "api.pagerduty.unresolvable.invalid";

    if is_behind_a_proxy() {
        let strict = SsrfPolicy::default();
        let slack_err = fixed_provider_json_call(
            &strict,
            "Slack address",
            Method::POST,
            &format!("https://{SLACK_HOST}/api/oauth.v2.access"),
            None,
            Some("application/x-www-form-urlencoded"),
            None,
        )
        .await
        .err()
        .ok_or("proxy should have refused tunnel to unresolvable Slack host")?;
        assert!(
            slack_err.contains(&format!("{SLACK_HOST}:443")),
            "expected proxy refusal for Slack host, got: {slack_err}"
        );

        let ms_err = fixed_provider_json_call(
            &strict,
            "Microsoft address",
            Method::GET,
            &format!("https://{MS_HOST}/oauth2/v2.0/token"),
            None,
            None,
            None,
        )
        .await
        .err()
        .ok_or("proxy should have refused tunnel to unresolvable Microsoft host")?;
        assert!(
            ms_err.contains(&format!("{MS_HOST}:443")),
            "expected proxy refusal for Microsoft host, got: {ms_err}"
        );

        let oauth = LiveVideoCallOAuthProvider::new(VideoCallOAuthConfig::default());
        let zoom_post = oauth
            .post_json(
                &format!("https://{ZOOM_HOST}/oauth/token"),
                HeaderMap::new(),
                String::new(),
            )
            .await
            .err()
            .ok_or("proxy should have refused tunnel to unresolvable Zoom token host")?;
        assert!(
            format!("{zoom_post:?}").contains(&format!("{ZOOM_HOST}:443")),
            "expected proxy refusal for Zoom POST, got: {zoom_post:?}"
        );
        let zoom_get = oauth
            .get_json(
                &format!("https://{ZOOM_HOST}/v2/users/me"),
                HeaderMap::new(),
            )
            .await
            .err()
            .ok_or("proxy should have refused tunnel to unresolvable Zoom userinfo host")?;
        assert!(
            format!("{zoom_get:?}").contains(&format!("{ZOOM_HOST}:443")),
            "expected proxy refusal for Zoom GET, got: {zoom_get:?}"
        );

        let transport = CatalogTransport::new(vec![IMPORT_HOST.to_string()]);
        let import_err = transport
            .send(HttpRequest {
                url: format!("https://{IMPORT_HOST}/services"),
                headers: Vec::new(),
                timeout_ms: 5_000,
            })
            .await
            .err()
            .ok_or("proxy should have refused tunnel to unresolvable tool import host")?;
        assert!(
            format!("{import_err:?}").contains(&format!("{IMPORT_HOST}:443")),
            "expected proxy refusal for tool import host, got: {import_err:?}"
        );

        // Forbidden and private targets stay rejected even behind a proxy.
        assert!(fixed_provider_json_call(
            &strict,
            "Slack address",
            Method::POST,
            &format!("https://{PRIVATE}/api/oauth.v2.access"),
            None,
            None,
            None,
        )
        .await
        .is_err());
        assert!(fixed_provider_json_call(
            &strict,
            "Slack address",
            Method::POST,
            "https://localhost/api/oauth.v2.access",
            None,
            None,
            None,
        )
        .await
        .is_err());
        return Ok(());
    }

    let asked =
        asked_by("fixed_cloud_providers_and_tool_import_ask_the_proxy_without_local_dns").await?;
    assert_eq!(
        asked,
        [
            format!("CONNECT {SLACK_HOST}:443"),
            format!("CONNECT {MS_HOST}:443"),
            format!("CONNECT {ZOOM_HOST}:443"),
            format!("CONNECT {ZOOM_HOST}:443"),
            format!("CONNECT {IMPORT_HOST}:443"),
        ]
    );

    // Without a proxy, private addresses stay strictly rejected.
    let strict = SsrfPolicy::default();
    assert!(fixed_provider_json_call(
        &strict,
        "Slack address",
        Method::POST,
        &format!("https://{PRIVATE}/api/oauth.v2.access"),
        None,
        None,
        None,
    )
    .await
    .is_err());
    let oauth = LiveVideoCallOAuthProvider::new(VideoCallOAuthConfig::default());
    assert!(oauth
        .post_json(
            &format!("https://{PRIVATE}/oauth/token"),
            HeaderMap::new(),
            String::new(),
        )
        .await
        .is_err());
    Ok(())
}

/// #21680: Slack, Microsoft Teams, and Video Call OAuth connect apps read
/// `ALLOW_PRIVATE_NETWORK_WEBHOOKS` and `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`
/// instead of hardcoding `SsrfPolicy::default()`.
#[test]
fn connect_apps_read_private_network_webhook_policy_from_env() {
    let empty = EnvSource::from_pairs(std::iter::empty::<(&str, &str)>());
    assert!(
        !SlackConnectApp::from_env(&empty)
            .ssrf_policy
            .allow_private_networks
    );
    assert!(
        !TeamsConnectApp::from_env(&empty)
            .ssrf_policy
            .allow_private_networks
    );
    assert!(
        !VideoCallOAuthConfig::from_env(&empty)
            .ssrf_policy
            .allow_private_networks
    );

    let env = EnvSource::from_pairs([
        ("ALLOW_PRIVATE_NETWORK_WEBHOOKS", "true"),
        (
            "PRIVATE_NETWORK_WEBHOOK_ALLOWLIST",
            "slack.com,10.20.0.0/16",
        ),
    ]);
    for policy in [
        SlackConnectApp::from_env(&env).ssrf_policy,
        TeamsConnectApp::from_env(&env).ssrf_policy,
        VideoCallOAuthConfig::from_env(&env).ssrf_policy,
    ] {
        assert!(policy.allow_private_networks);
        assert_eq!(policy.allowlist.len(), 2);
        assert!(policy
            .validate_url_and_ips(
                "https://slack.com/api/oauth.v2.access",
                &[std::net::IpAddr::V4(std::net::Ipv4Addr::new(10, 20, 1, 5))],
            )
            .is_ok());
    }
}
