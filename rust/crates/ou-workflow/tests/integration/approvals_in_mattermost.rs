//! Request Approval asks in a channel of the project's Mattermost server, however a person writes
//! the channel's name (#17281).

use std::future::IntoFuture;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::Html;
use axum::{Json, Router};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_workflow::{LiveIntegrationBackend, WorkflowStatus};
use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::net::TcpListener;

use crate::workflow_approvals::{StaticWorkspaceAuth, MATTERMOST_TEAM};
use crate::workflow_engine_suite::{edge, engine_with, node, request, workflow, wrote};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const CHANNEL: &str = "releaseapprovals1234567890";
const BOT: &str = "oneuptimebot12345678901234";
const CARD: &str = "thecardthatwasposted123456";

/// The Mattermost server of a test: one team with one channel, `release-approvals`, shown as
/// "Release Approvals". Everybody in the team may join it, and the bot has not yet.
#[derive(Debug, Default)]
struct Mattermost {
    is_bot_in_channel: bool,
    /// The calls it turns away, each once, as a server does that starts.
    turns_away: Vec<&'static str>,
    /// Every call, in order, with `TEAM` and `CHANNEL` for the ids.
    calls: Vec<String>,
    /// The channel of each card it took.
    posted_in: Vec<Value>,
}

async fn answer(
    State(server): State<Arc<Mutex<Mattermost>>>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> (StatusCode, Json<Value>) {
    let mut server = server.lock();
    let channel = json!({
        "id": CHANNEL,
        "team_id": MATTERMOST_TEAM,
        "name": "release-approvals",
        "display_name": "Release Approvals",
        "type": "O",
    });
    let call = format!("{method} {uri}")
        .replace(MATTERMOST_TEAM, "TEAM")
        .replace(CHANNEL, "CHANNEL");
    if let Some(at) = server.turns_away.iter().position(|away| *away == call) {
        server.turns_away.remove(at);
        server.calls.push(call);
        return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({})));
    }
    let (status, answer) = match call.as_str() {
        "GET /api/v4/users/me" => (StatusCode::OK, json!({ "id": BOT })),
        "GET /api/v4/users/me/teams" => (StatusCode::OK, json!([{ "id": MATTERMOST_TEAM }])),
        "GET /api/v4/teams/TEAM/channels/name/release-approvals" => (StatusCode::OK, channel),
        "GET /api/v4/teams/TEAM/channels?page=0&per_page=200" => (StatusCode::OK, json!([channel])),
        "GET /api/v4/users/me/teams/TEAM/channels" => (StatusCode::OK, json!([])),
        "POST /api/v4/channels/CHANNEL/members" => {
            server.is_bot_in_channel = true;
            (StatusCode::CREATED, json!({ "user_id": BOT }))
        }
        "POST /api/v4/posts" if server.is_bot_in_channel => {
            let card: Value = serde_json::from_slice(&body).unwrap_or_default();
            server.posted_in.push(card["channel_id"].clone());
            (StatusCode::CREATED, json!({ "id": CARD }))
        }
        "POST /api/v4/posts" => (
            StatusCode::FORBIDDEN,
            json!({
                "id": "api.context.permissions.app_error",
                "message": "You do not have the appropriate permissions.",
            }),
        ),
        _ => (
            StatusCode::NOT_FOUND,
            json!({
                "id": "app.channel.get_by_name.missing.app_error",
                "message": "Channel does not exist.",
            }),
        ),
    };
    server.calls.push(call);
    (status, Json(answer))
}

/// Runs a workflow that asks in `channels`: what its step wrote into the run's log, and the
/// Mattermost server afterwards.
async fn ask_in(channels: &str) -> TestResult<(Vec<String>, Arc<Mutex<Mattermost>>)> {
    ask_of(Mattermost::default(), channels).await
}

/// The same of the Mattermost server `asked`.
async fn ask_of(
    asked: Mattermost,
    channels: &str,
) -> TestResult<(Vec<String>, Arc<Mutex<Mattermost>>)> {
    let server = Arc::new(Mutex::new(asked));
    let app = Router::new()
        .fallback(answer)
        .with_state(Arc::clone(&server));
    Ok((ask_at(app, channels).await?, server))
}

/// The same with `app` at the address of the Mattermost server: what the step wrote.
async fn ask_at(app: Router, channels: &str) -> TestResult<Vec<String>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base_url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(axum::serve(listener, app).into_future());

    let ask = json!({
        "title": "Release 1.5",
        "summary": "Roll out 1.5",
        "notify-channels": channels,
    });
    let (mut engine, _) = engine_with(vec![workflow(
        "release",
        vec![
            node("start", "manual", json!({})),
            node("ask", "request-approval", ask),
        ],
        vec![edge("start", "success", "ask")],
    )]);
    let this_machine = SsrfPolicy {
        allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_owned())],
        ..SsrfPolicy::default()
    };
    engine.integration_backend = Arc::new(
        LiveIntegrationBackend::new()
            .with_workspace_auth_loader(Arc::new(StaticWorkspaceAuth { base_url }))
            .with_token_signing_key("test-workflow-approval-signing-key")
            .with_ssrf_policy(this_machine)
            .with_chat_first_wait(Duration::from_millis(1)),
    );
    let run = engine.execute(request("release")).await?;
    assert_eq!(run.workflow_status, WorkflowStatus::Waiting, "{}", run.logs);
    Ok(wrote(&run, "ask").into_iter().map(str::to_owned).collect())
}

/// By its handle, with and without the sign that a chat tool puts before one, and by the name
/// that people see.
#[tokio::test]
async fn an_approval_is_asked_for_however_its_channel_is_written() -> TestResult {
    for written in [
        "release-approvals",
        "#release-approvals",
        "~release-approvals",
        "Release Approvals",
        "~Release Approvals",
    ] {
        let (log, server) = ask_in(&format!("mattermost:{written}")).await?;
        assert_eq!(server.lock().posted_in, [json!(CHANNEL)], "{written}");
        let delivered = format!("Approval notification cards delivered to: mattermost:{written}.");
        assert!(log.contains(&delivered), "{log:?}");
    }
    Ok(())
}

/// As for the other messages, so that nobody has to add the bot by hand.
#[tokio::test]
async fn the_bot_joins_a_public_channel_to_ask_in_it() -> TestResult {
    let (_, server) = ask_in("mattermost:release-approvals").await?;
    assert_eq!(
        server.lock().calls,
        [
            "GET /api/v4/teams/TEAM/channels/name/release-approvals",
            "POST /api/v4/posts",
            "GET /api/v4/users/me",
            "POST /api/v4/channels/CHANNEL/members",
            "POST /api/v4/posts",
        ]
    );
    Ok(())
}

/// A company's own server is away for a moment while it is updated: what it turned away is asked
/// again, and the approval is asked for once.
#[tokio::test]
async fn an_approval_is_asked_for_while_mattermost_starts() -> TestResult {
    let channel = "GET /api/v4/teams/TEAM/channels/name/release-approvals";
    let post = "POST /api/v4/posts";
    let starting = Mattermost {
        is_bot_in_channel: true,
        turns_away: vec![channel, post, post],
        ..Mattermost::default()
    };
    let (log, server) = ask_of(starting, "mattermost:release-approvals").await?;
    let server = server.lock();
    assert_eq!(server.calls, [channel, channel, post, post, post]);
    assert_eq!(server.posted_in, [json!(CHANNEL)]);
    let delivered =
        "Approval notification cards delivered to: mattermost:release-approvals.".to_owned();
    assert!(log.contains(&delivered), "{log:?}");
    Ok(())
}

/// A name that no handle can be is looked for among the names people see, and is no part of an
/// address.
#[tokio::test]
async fn a_channels_name_does_not_change_what_mattermost_is_asked_for() -> TestResult {
    for written in [
        "Night shift",
        "Ops/Database",
        "Who is on call?",
        "Release #2",
    ] {
        let (_, server) = ask_in(&format!("mattermost:{written}")).await?;
        assert_eq!(
            server.lock().calls,
            [
                "GET /api/v4/users/me/teams",
                "GET /api/v4/teams/TEAM/channels?page=0&per_page=200",
                "GET /api/v4/users/me/teams/TEAM/channels",
            ],
            "{written}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_channel_that_does_not_exist_is_named_in_the_runs_log() -> TestResult {
    let (log, server) = ask_in("mattermost:~nowhere").await?;
    assert_eq!(server.lock().posted_in, Vec::<Value>::new());
    let said = "Approval notifications: 0 delivered, 1 failed (mattermost:~nowhere: The Mattermost channel ~nowhere was not found. If it is a private channel, add OneUptime's bot to it in Mattermost.).";
    assert!(log.iter().any(|line| line == said), "{log:?}");
    Ok(())
}

/// The server moved, and a sign-in page answers at its address: nobody was asked, and the channel
/// is not what is wrong.
#[tokio::test]
async fn a_web_page_in_the_place_of_mattermost_asked_nobody() -> TestResult {
    for channel in [CHANNEL, "~release-approvals"] {
        let page = Router::new().fallback(|| async { Html("<h1>Sign in</h1>") });
        let log = ask_at(page, &format!("mattermost:{channel}")).await?;
        let said = format!("Approval notifications: 0 delivered, 1 failed (mattermost:{channel}: OneUptime could not read what the Mattermost server answered. Something else may be at its address now, such as a sign-in page. Check the address in Project Settings > Workspace > Mattermost.).");
        assert!(log.contains(&said), "{log:?}");
    }
    Ok(())
}
