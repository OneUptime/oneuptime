//! Incidents, alerts and episodes that are deleted while on-call policies page about them (#20773):
//! nobody hears of them any more, and what the chats said of the paging says that they are gone.

use crate::chat_pages_pg::{Chat, OPS};
use crate::on_call_world::{Kind, OnCallWorld, Severity, State, TestResult, ADA, BOB};
use ou_db_pg::testing::RecordedChannels;
use ou_db_pg::workspace_messaging::{WorkspaceMessaging, WorkspaceType};
use ou_db_pg::InteractionProps;
use std::sync::Arc;
use uuid::Uuid;

/// Each kind of record, and what a message calls the first one of the project.
pub(crate) const RECORDS: [(Kind, &str); 4] = [
    (Kind::Incident, "Incident #1"),
    (Kind::Alert, "Alert #1"),
    (Kind::IncidentEpisode, "Incident Episode #1"),
    (Kind::AlertEpisode, "Alert Episode #1"),
];

/// Has the messages of on-call runs kept as they are drawn in the project's Slack.
pub(crate) fn slack_of(w: &OnCallWorld) -> Arc<RecordedChannels> {
    let slack = RecordedChannels::connected_to(vec![WorkspaceType::Slack], Vec::new());
    let slack = Arc::new(slack);
    w.chats
        .fill(Arc::clone(&slack) as Arc<dyn WorkspaceMessaging>);
    slack
}

/// The line that a notification shows of the message of `run`.
fn says(slack: &RecordedChannels, run: Uuid) -> TestResult<String> {
    let message = slack.message_of_run(run).ok_or("it has no message")?;
    Ok(message.text)
}

/// One policy pages Ada, who hears of it once more after ten minutes, and Bob after her; another
/// waits for OneUptime AI. Neither goes on once the record is deleted, and the message of each
/// says so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nobody_is_paged_about_a_deleted_record_any_more_and_its_messages_say_so() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let slack = slack_of(&w);
    w.notify(ADA, 10).await?;
    let primary = w.policy("Primary", &[(&[ADA], 30), (&[BOB], 30)]).await?;
    let backup = w.policy("Backup", &[(&[BOB], 30)]).await?;
    for (kind, name) in RECORDS {
        let record = w.open(kind, Severity::Critical, &[primary]).await?;
        assert_eq!(w.wait_for_people(kind, record, 1).await?, ["Ada"], "{name}");
        w.hold(kind, record, backup).await?;
        w.settle().await;
        let runs = w.runs(kind, record).await?;
        let [paging, held] = runs.as_slice() else {
            return Err(format!("{name}: {runs:?}").into());
        };
        assert_eq!(
            says(&slack, paging.id)?,
            format!("Primary is paging for {name}")
        );

        w.delete(kind.table(), record).await?;
        w.settle().await;
        assert!(w.runs(kind, record).await?.is_empty(), "{name}");
        assert!(w.pages(kind, record).await?.is_empty(), "{name}");
        assert_eq!(
            says(&slack, paging.id)?,
            format!("{name} was deleted, so Primary stopped paging")
        );
        assert_eq!(
            says(&slack, held.id)?,
            format!("{name} was deleted, so Backup did not page anyone")
        );

        let emailed = w.mail.people();
        w.person_page_job(11).await?;
        w.run_job(31).await?;
        w.settle().await;
        assert_eq!(w.mail.people(), emailed, "{name}");
    }
    Ok(())
}

/// Somebody acknowledged the incident before it was deleted. The message of its run goes on to say
/// how the paging ended.
#[tokio::test]
async fn a_message_that_says_how_the_paging_ended_stays_as_the_record_is_deleted() -> TestResult {
    let w = ou_testkit::or_skip!(OnCallWorld::new().await?);
    let slack = slack_of(&w);
    let policy = w.policy("Primary", &[(&[ADA], 30)]).await?;
    let kind = Kind::Incident;
    let incident = w.open(kind, Severity::Critical, &[policy]).await?;
    w.wait_for_people(kind, incident, 1).await?;
    let root = InteractionProps::root();
    w.move_to(kind, incident, State::Acknowledged, &root)
        .await?;
    w.settle().await;
    let runs = w.runs(kind, incident).await?;
    let run = runs.first().ok_or("no run")?.id;
    let ended = slack.message_of_run(run).ok_or("it has no message")?;
    assert_eq!(
        ended.text,
        "Incident #1 moved to Acknowledged, so Primary stopped paging"
    );

    w.delete(kind.table(), incident).await?;
    w.settle().await;
    assert_eq!(slack.message_of_run(run), Some(ended));
    Ok(())
}

/// Ada pages Bob from a channel. Once somebody deletes the alert, the message that showed how the
/// page goes says so there, and nothing new is posted.
#[tokio::test]
async fn the_channel_somebody_paged_from_says_that_the_alert_was_deleted() -> TestResult {
    let chat = ou_testkit::or_skip!(Chat::new().await?);
    let w = &chat.on_call;
    chat.command("U0ADA", OPS, "page <@U0BOB|bob> Checkout is slow")
        .await?;
    let alert = w.alert_called("Checkout is slow").await?;
    assert_eq!(w.paged(Kind::Alert, alert, 1).await?, ["Bob"]);
    w.settle().await;
    let shown = chat.slack.shown_in(OPS);
    assert!(
        matches!(shown.as_slice(), [page] if page.starts_with("📟 Ada Lovelace is paging for Alert #1")),
        "{shown:?}"
    );
    let posted = chat.slack.sent("chat.postMessage").len();

    w.delete("Alert", alert).await?;
    w.settle().await;
    let shown = chat.slack.shown_in(OPS);
    assert_eq!(
        shown,
        ["🗑️ Alert #1 was deleted, so paging stopped\n\n“Checkout is slow”\n\n• Bob Kahn: paged once · by email"]
    );
    assert_eq!(chat.slack.sent("chat.postMessage").len(), posted);
    Ok(())
}
