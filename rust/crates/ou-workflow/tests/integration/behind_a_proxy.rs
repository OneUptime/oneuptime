//! What a workflow step sends goes through the outbound proxy the environment names, and directly
//! to a host in `NO_PROXY` (#17203). Each test runs itself again as a child process behind such a
//! proxy, which then tells what it was asked for.

use std::future::IntoFuture;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use async_trait::async_trait;
use axum::extract::State;
use axum::http::Uri;
use axum::routing::any;
use axum::{Json, Router};
use ou_http_kit::testing::{
    is_behind_a_proxy, run_behind_a_proxy, run_behind_a_proxy_set_as, TestError, THE_PROXY,
};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_sandbox::{DnsLookup, SandboxError};
use ou_workflow::{InMemoryBaseModelStore, LiveIntegrationBackend};
use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::net::TcpListener;

use crate::coverage_steps_and_integrations::exec_step;
use crate::workflow_approvals::StaticWorkspaceAuth;

type TestResult = Result<(), TestError>;

/// The path of an incoming webhook, as Mattermost makes them.
const MATTERMOST_HOOK: &str = "/hooks/abcdefghij0123456789abcdef";

/// Every name is found here.
#[derive(Debug)]
struct Found(Ipv4Addr);

#[async_trait]
impl DnsLookup for Found {
    async fn lookup(&self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, SandboxError> {
        Ok(vec![IpAddr::V4(self.0)])
    }
}

/// The steps of a server whose names are all found at `address`, connected to the Mattermost
/// server at `mattermost`.
fn steps(address: Ipv4Addr, mattermost: &str) -> LiveIntegrationBackend {
    LiveIntegrationBackend::new()
        .with_dns_lookup(Arc::new(Found(address)))
        .with_workspace_auth_loader(Arc::new(StaticWorkspaceAuth {
            base_url: mattermost.to_owned(),
        }))
        .with_token_signing_key("test-workflow-approval-signing-key")
}

/// The output the step goes on from, and the error it gives, if any.
async fn run(
    steps: &LiveIntegrationBackend,
    step: &str,
    args: Value,
) -> Result<(String, Value), TestError> {
    let models = Arc::new(InMemoryBaseModelStore::default());
    let (came_to, _) = exec_step(steps, step, args, &models, "proj-1", 60_000).await?;
    let error = came_to.return_values["error"].clone();
    Ok((came_to.execute_port, error.into()))
}

/// A chat server that takes every message at `chat.test`: its address, and where it was asked.
async fn chat_server() -> std::io::Result<(String, Arc<Mutex<Vec<String>>>)> {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .fallback(any(
            |State(asked): State<Arc<Mutex<Vec<String>>>>, uri: Uri| async move {
                asked.lock().push(uri.path().to_owned());
                Json(json!({}))
            },
        ))
        .with_state(Arc::clone(&asked));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://chat.test:{}", listener.local_addr()?.port());
    tokio::spawn(axum::serve(listener, app).into_future());
    Ok((base, asked))
}

/// `chat.test` may be this machine.
fn allowing_the_chat_server() -> SsrfPolicy {
    SsrfPolicy {
        allowlist: vec![AllowlistEntry::ExactHost("chat.test".to_owned())],
        ..SsrfPolicy::default()
    }
}

/// An approval's card for a channel of the connected Mattermost server, which is asked what team
/// the channel is in: the card's buttons are signed for it.
fn mattermost_card() -> Value {
    json!({ "kind": "mattermost", "channel": "mmchan12345678901234567890" })
}

#[tokio::test]
async fn what_a_step_sends_goes_through_the_proxy() -> TestResult {
    if is_behind_a_proxy() {
        let steps = steps(
            Ipv4Addr::new(93, 184, 216, 34),
            "http://mattermost.example.com",
        );
        // The test's proxy opens no connection to a server over https.
        let mut said = Vec::new();
        for (step, webhook) in [
            (
                "slack-send-message-to-channel",
                "https://hooks.slack.com/services/T0/B0/not-a-token",
            ),
            (
                "microsoft-teams-send-message-to-channel",
                "https://example.webhook.office.com/webhookb2/not-a-token",
            ),
            (
                "discord-send-message-to-channel",
                "https://discord.com/api/webhooks/1/not-a-token",
            ),
        ] {
            let args = json!({ "webhook-url": webhook, "text": "Deploy finished" });
            said.push(run(&steps, step, args).await?);
        }
        let refused = |host: &str| {
            let error = format!("The outbound proxy did not open a connection to {host}:443: it answered 502 Bad Gateway. The request was not sent. Ask whoever runs this OneUptime server to let the proxy reach that host.");
            ("error".to_owned(), json!(error))
        };
        assert_eq!(
            said,
            [
                refused("hooks.slack.com"),
                refused("example.webhook.office.com"),
                refused("discord.com"),
            ]
        );

        let args = json!({
            "webhook-url": format!("http://mattermost.example.com{MATTERMOST_HOOK}"),
            "text": "Deploy finished",
        });
        let sent = run(&steps, "mattermost-send-message-to-channel", args).await?;
        assert_eq!(sent, ("success".to_owned(), Value::Null));
        let posted = run(&steps, "request-approval-notify", mattermost_card()).await?;
        assert_eq!(posted, ("success".to_owned(), Value::Null));

        let message = json!({
            "zabbix-url": "http://zabbix.example.com",
            "api-token": "not-a-token",
            "event-id": "42",
            "what-to-do": "message",
            "message": "Deploy finished",
        });
        // The proxy's own answer is not Zabbix's.
        let (port, _) = run(&steps, "zabbix-update-problem", message).await?;
        assert_eq!(port, "error");
        return Ok(());
    }
    let asked = run_behind_a_proxy(
        "behind_a_proxy::what_a_step_sends_goes_through_the_proxy",
        "",
    )
    .await?;
    assert_eq!(
        asked,
        [
            "CONNECT hooks.slack.com:443",
            "CONNECT example.webhook.office.com:443",
            "CONNECT discord.com:443",
            "POST http://mattermost.example.com/hooks/abcdefghij0123456789abcdef",
            "GET http://mattermost.example.com/api/v4/channels/mmchan12345678901234567890",
            "POST http://mattermost.example.com/api/v4/posts",
            "POST http://zabbix.example.com/api_jsonrpc.php",
        ]
    );
    Ok(())
}

// #18621
#[tokio::test]
async fn a_message_in_connected_teams_asks_nobody_while_the_setting_names_no_cloud() -> TestResult {
    if is_behind_a_proxy() {
        let steps = steps(
            Ipv4Addr::new(93, 184, 216, 34),
            "http://mattermost.example.com",
        );
        let channel = "19:ops@thread.tacv2";
        let message = json!({ "channel-id": channel, "text": "Deploy finished" });
        let approval = json!({ "kind": "teams", "channel": channel });
        let why = "Microsoft Teams Bot Framework token acquisition failed: \
                   MICROSOFT_TEAMS_CLOUD is \"gcc-hihg\", which names no Microsoft cloud. \
                   Set it to gcc, gcc-high or dod, or leave it unset for the commercial cloud.";
        for (step, args) in [
            ("microsoft-teams-send-message-to-channel", message),
            ("request-approval-notify", approval),
        ] {
            let said = run(&steps, step, args).await?;
            assert_eq!(said, ("error".to_owned(), json!(why)), "{step}");
        }
        return Ok(());
    }
    let settings = [
        ("HTTPS_PROXY", THE_PROXY),
        ("HTTP_PROXY", THE_PROXY),
        ("MICROSOFT_TEAMS_CLOUD", "gcc-hihg"),
        ("MICROSOFT_TEAMS_APP_CLIENT_ID", "app-1"),
        ("MICROSOFT_TEAMS_APP_CLIENT_SECRET", "made-up-app-secret"),
    ];
    let (asked, _) = run_behind_a_proxy_set_as(
        "behind_a_proxy::a_message_in_connected_teams_asks_nobody_while_the_setting_names_no_cloud",
        &settings,
    )
    .await?;
    assert_eq!(asked, Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn what_a_step_sends_to_a_host_in_no_proxy_goes_there_directly() -> TestResult {
    if is_behind_a_proxy() {
        let (base, heard) = chat_server().await?;
        let steps = steps(Ipv4Addr::LOCALHOST, &base)
            .with_ssrf_policy(allowing_the_chat_server())
            .with_enforce_provider_hosts(false);
        for (step, path) in [
            ("slack-send-message-to-channel", "slack"),
            ("microsoft-teams-send-message-to-channel", "teams"),
            ("discord-send-message-to-channel", "discord"),
        ] {
            let args =
                json!({ "webhook-url": format!("{base}/{path}"), "text": "Deploy finished" });
            let sent = run(&steps, step, args).await?;
            assert_eq!(sent, ("success".to_owned(), Value::Null));
        }
        let posted = run(&steps, "request-approval-notify", mattermost_card()).await?;
        assert_eq!(posted, ("success".to_owned(), Value::Null));
        assert_eq!(
            *heard.lock(),
            [
                "/slack",
                "/teams",
                "/discord",
                "/api/v4/channels/mmchan12345678901234567890",
                "/api/v4/posts",
            ]
        );
        return Ok(());
    }
    let asked = run_behind_a_proxy(
        "behind_a_proxy::what_a_step_sends_to_a_host_in_no_proxy_goes_there_directly",
        "chat.test",
    )
    .await?;
    assert_eq!(asked, Vec::<String>::new());
    Ok(())
}

// The outbound proxy leads to the internet, and seldom to a server on a private network.
#[tokio::test]
async fn a_message_to_a_mattermost_server_on_this_network_goes_past_the_proxy() -> TestResult {
    if is_behind_a_proxy() {
        let (base, heard) = chat_server().await?;
        let steps = steps(Ipv4Addr::LOCALHOST, &base).with_ssrf_policy(allowing_the_chat_server());
        let args = json!({
            "webhook-url": format!("{base}{MATTERMOST_HOOK}"),
            "text": "Deploy finished",
        });
        let sent = run(&steps, "mattermost-send-message-to-channel", args).await?;
        assert_eq!(sent, ("success".to_owned(), Value::Null));
        assert_eq!(*heard.lock(), [MATTERMOST_HOOK]);
        return Ok(());
    }
    let asked = run_behind_a_proxy(
        "behind_a_proxy::a_message_to_a_mattermost_server_on_this_network_goes_past_the_proxy",
        "",
    )
    .await?;
    assert_eq!(asked, Vec::<String>::new());
    Ok(())
}
