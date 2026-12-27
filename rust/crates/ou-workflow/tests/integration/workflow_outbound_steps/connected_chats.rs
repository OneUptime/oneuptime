//! A message to a connected chat that does not take it: the step ends while the run still has the
//! time for what follows its Error output.

use super::*;
use crate::workflow_approvals::StaticWorkspaceAuth;
use ou_notifications::messaging_push::TelegramClient;
use ou_notifications::teams::fake_microsoft::FakeMicrosoft;
use ou_notifications::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use std::future::pending;
use std::sync::atomic::{AtomicUsize, Ordering};

/// The address of a chat that gives every message this `answer` and asks to be left alone for a
/// minute, or that never answers; and how often it was asked.
async fn unwilling_chat(answer: Option<StatusCode>) -> std::io::Result<(String, Arc<AtomicUsize>)> {
    let asked = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&asked);
    let app = Router::new().fallback(move || {
        count.fetch_add(1, Ordering::SeqCst);
        async move {
            match answer {
                Some(status) => (status, [(RETRY_AFTER, "60")], "slow down"),
                None => pending().await,
            }
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = format!("http://{}", listener.local_addr()?);
    tokio::spawn(axum::serve(listener, app).into_future());
    Ok((address, asked))
}

// #19373
#[tokio::test]
async fn a_connected_chat_that_takes_no_message_leaves_the_run_its_time() -> TestResult {
    let teams_step = "microsoft-teams-send-message-to-channel";
    let in_slack = json!({ "channel-name": "C0DEPLOYS1", "text": "Deploy finished" });
    let in_teams = json!({ "channel-name": "19:deploys@thread.tacv2", "text": "Deploy finished" });
    let in_telegram = json!({
        "bot-token": "123456789:AbCdEfGh0123456789",
        "chat-id": "-1001",
        "text": "Deploy finished",
    });
    let busy = Some(StatusCode::TOO_MANY_REQUESTS);
    // Its bot signs in here, and waits as long as the server's own.
    let microsoft = FakeMicrosoft::start().await?;
    let mut teams = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
    teams.sign_in_origin_override = Some(microsoft.address().to_owned());
    let teams = Arc::new(teams);
    for (answer, timeout_ms, component_id, args, reason) in [
        (busy, 60_000, SLACK_STEP, &in_slack, "Slack asked OneUptime to slow down. Wait a minute, then try again. Slack said: http_429."),
        (busy, 60_000, teams_step, &in_teams, "Microsoft Teams API failed: Microsoft Teams API returned HTTP 429: slow down"),
        (None, 3_000, SLACK_STEP, &in_slack, "Slack did not answer before the run's time was up. The message may have been sent all the same."),
        (None, 3_000, teams_step, &in_teams, "Microsoft Teams did not answer before the run's time was up. The message may have been sent all the same."),
        (None, 3_000, "telegram-send-message-to-chat", &in_telegram, "Telegram did not answer before the run's time was up. The message may have been sent all the same."),
    ] {
        let (address, asked) = unwilling_chat(answer).await?;
        let backend = on_this_machine()
            .with_slack_client(Arc::new(SlackClient::new(&address, false)))
            .with_teams_client(Arc::clone(&teams))
            .with_teams_app(FakeMicrosoft::app())
            .with_telegram_client(Arc::new(TelegramClient::new(&address)))
            .with_workspace_auth_loader(Arc::new(StaticWorkspaceAuth { base_url: address }));
        let run = run_step_on(backend, Some(timeout_ms), component_id, args.clone()).await?;
        let left = ("error".to_owned(), json!(reason));
        assert_eq!(chat_step_of(&run), Some(left), "{}", run.logs);
        assert!(run.step_trace.iter().any(|step| step.node_id == "after"));
        assert_eq!(asked.load(Ordering::SeqCst), 1, "{reason}");
    }
    Ok(())
}
