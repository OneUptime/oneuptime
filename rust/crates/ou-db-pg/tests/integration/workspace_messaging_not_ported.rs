//! A server whose workspace messaging is not ported yet posts nothing, and says so once per
//! process for each operation, at warn, so that nothing silently pretends to post. In a
//! binary of its own: what this process has said is the whole of what it checks.

use async_trait::async_trait;
use ou_db_pg::workspace_messaging::{
    ChannelMembersNotAdded, NotPortedWorkspaceMessaging, OnCallRunEnding, OnCallRunMessage,
    OnCallRunReader, PlaybookApproval, WorkspaceChannelNameSource, WorkspaceEventType,
    WorkspaceInviteReason, WorkspaceMessage, WorkspaceMessagesOfMany, WorkspaceMessaging,
    WorkspaceMessagingRelay, WorkspaceRecord, WorkspaceType,
};
use parking_lot::Mutex;

type TestResult = Result<(), Box<dyn std::error::Error>>;

static LOGGED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Keeps every line logged in this process. `tracing` hands its events to `log` while no
/// `tracing` subscriber is set (its `log` feature is on in this workspace).
struct CaptureLogger;

impl log::Log for CaptureLogger {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &log::Record<'_>) {
        LOGGED
            .lock()
            .push(format!("{} {}", record.level(), record.args()));
    }

    fn flush(&self) {}
}

static CAPTURE_LOGGER: CaptureLogger = CaptureLogger;

/// A run there is nothing to tell of.
struct NothingToTell;

#[async_trait]
impl OnCallRunReader for NothingToTell {
    async fn read_run(
        &self,
        _told_as: Option<&OnCallRunEnding>,
    ) -> Result<Option<OnCallRunMessage>, String> {
        Ok(None)
    }
}

/// Every call `messaging` answers, once.
async fn call_everything(messaging: &dyn WorkspaceMessaging) -> TestResult {
    let record = WorkspaceRecord::new(
        "11111111-1111-4111-8111-111111111111",
        WorkspaceEventType::Incident,
        "22222222-2222-4222-8222-222222222222",
    );
    let name = WorkspaceChannelNameSource::Numbered {
        number: 7,
        number_with_prefix: Some("INC-7".to_string()),
    };
    let message = WorkspaceMessage::new(record.clone(), "**Incident 7** was declared.");
    let created = messaging.open_record_channels(&record, &name, false).await;
    assert!(created.channels.is_empty() && created.members_not_added.is_empty());
    assert!(messaging
        .open_channels_for_rules_that_now_match(&record)
        .await
        .is_empty());
    let not_added = ChannelMembersNotAdded::new(WorkspaceType::Slack, Vec::new(), Vec::new());
    messaging
        .note_members_not_added(&record, &[not_added])
        .await;
    assert!(messaging.post_message(&message).await.is_empty());
    messaging
        .post_messages_together(&WorkspaceMessagesOfMany::default())
        .await;
    messaging
        .invite_users(&record, &["u".to_string()], WorkspaceInviteReason::Owners)
        .await;
    messaging.invite_teams(&record, &["t".to_string()]).await;
    messaging
        .archive_record_channels(&record, "Resolved.")
        .await;
    messaging.refresh_channel_topic(&record).await;
    messaging.refresh_announcement_card(&record).await;
    messaging
        .draw_on_call_run("p", "run", &NothingToTell)
        .await?;
    let approval = PlaybookApproval {
        project_id: "p".to_string(),
        run_id: "r".to_string(),
        step_index: 2,
    };
    assert_eq!(messaging.post_playbook_approval(&approval).await, 0);
    messaging.refresh_playbook_approvals("p", "r").await;
    Ok(())
}

#[tokio::test]
async fn each_operation_says_once_that_it_is_not_ported_and_posts_nothing() -> TestResult {
    let _ = log::set_logger(&CAPTURE_LOGGER);
    log::set_max_level(log::LevelFilter::Trace);

    // Asked twice, directly and through a relay nothing has filled: said once each.
    call_everything(&NotPortedWorkspaceMessaging).await?;
    call_everything(&WorkspaceMessagingRelay::new()).await?;

    let operations = [
        "open_record_channels",
        "open_channels_for_rules_that_now_match",
        "note_members_not_added",
        "post_message",
        "post_messages_together",
        "invite_users",
        "invite_teams",
        "archive_record_channels",
        "refresh_channel_topic",
        "refresh_announcement_card",
        "draw_on_call_run",
        "post_playbook_approval",
        "refresh_playbook_approvals",
    ];
    let logged = LOGGED.lock().clone();
    for operation in operations {
        let line = format!("WARN workspace messaging is not ported yet: {operation}");
        assert_eq!(
            logged.iter().filter(|logged| **logged == line).count(),
            1,
            "{line}\n{logged:#?}"
        );
    }
    assert_eq!(
        logged
            .iter()
            .filter(|line| line.contains("workspace messaging"))
            .count(),
        operations.len(),
        "{logged:#?}"
    );
    Ok(())
}
