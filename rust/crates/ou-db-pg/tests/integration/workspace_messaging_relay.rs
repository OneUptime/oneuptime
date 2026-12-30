//! Verifies that `NoopWorkspaceMessaging` silently drops calls without warning (for tests) and
//! that an unfilled `WorkspaceMessagingRelay` posts nothing while logging a single warning per
//! operation across every `WorkspaceMessaging` trait method.

use async_trait::async_trait;
use ou_db_pg::workspace_messaging::{
    ChannelMembersNotAdded, NewRecordPost, NoopWorkspaceMessaging, OnCallRunEnding,
    OnCallRunMessage, OnCallRunReader, PlaybookApproval, WaitingPosts, WorkspaceChannelNameSource,
    WorkspaceEventType, WorkspaceInviteReason, WorkspaceMessage, WorkspaceMessagesOfMany,
    WorkspaceMessaging, WorkspaceMessagingRelay, WorkspaceRecord, WorkspaceType,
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
    let new_post = NewRecordPost {
        record: &record,
        channels_named_from: Some(&name),
        is_private: false,
        created: Some(&message),
        is_last_try: false,
    };
    messaging.announce_record(&new_post).await?;
    assert!(messaging
        .open_channels_for_rules_that_now_match(&record)
        .await
        .is_empty());
    let not_added = ChannelMembersNotAdded::new(WorkspaceType::Slack, Vec::new(), Vec::new());
    messaging
        .note_members_not_added(&record, &[not_added])
        .await;
    assert!(messaging.post_message(&message).await.is_empty());
    messaging.post_message_soon(&message).await;
    messaging.post_held_messages(&record).await?;
    messaging
        .post_waiting(WaitingPosts::OfNewRecord(&record), false)
        .await?;
    messaging
        .post_messages_together(&WorkspaceMessagesOfMany::default())
        .await;
    assert!(messaging.connected_workspaces("p").await.is_empty());
    assert!(messaging
        .account_in_workspace("p", "u", WorkspaceType::Slack)
        .await
        .is_none());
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
    messaging.draw_on_call_run_later("run").await;
    let approval = PlaybookApproval {
        project_id: "p".to_string(),
        run_id: "r".to_string(),
        step_index: 2,
    };
    assert_eq!(messaging.post_playbook_approval(&approval).await, 0);
    assert_eq!(messaging.try_post_playbook_approval(&approval).await?, 0);
    assert!(messaging
        .render_playbook_approval(&approval, &["en"])
        .await
        .is_none());
    messaging.refresh_playbook_approvals("p", "r").await;
    messaging.start_video_calls_for_record(&record).await?;
    messaging.refresh_kept_message_blocks("p", "k", &[]).await;
    Ok(())
}

#[tokio::test]
async fn noop_is_silent_and_unfilled_relay_warns_once_for_every_operation() -> TestResult {
    let _ = log::set_logger(&CAPTURE_LOGGER);
    log::set_max_level(log::LevelFilter::Trace);

    // NoopWorkspaceMessaging is silent across every method.
    call_everything(&NoopWorkspaceMessaging).await?;
    assert_eq!(
        LOGGED
            .lock()
            .iter()
            .filter(|line| line.contains("workspace messaging"))
            .count(),
        0,
        "NoopWorkspaceMessaging must never emit relay warnings"
    );

    // Unfilled WorkspaceMessagingRelay warns once per operation across all 23 methods, even when
    // called twice.
    let relay = WorkspaceMessagingRelay::new();
    call_everything(&relay).await?;
    call_everything(&relay).await?;

    let operations = [
        "open_record_channels",
        "announce_record",
        "open_channels_for_rules_that_now_match",
        "note_members_not_added",
        "post_message",
        "post_message_soon",
        "post_held_messages",
        "post_waiting",
        "post_messages_together",
        "connected_workspaces",
        "account_in_workspace",
        "invite_users",
        "invite_teams",
        "archive_record_channels",
        "refresh_channel_topic",
        "refresh_announcement_card",
        "draw_on_call_run",
        "draw_on_call_run_later",
        "post_playbook_approval",
        "try_post_playbook_approval",
        "render_playbook_approval",
        "refresh_playbook_approvals",
        "start_video_calls_for_record",
        "refresh_kept_message_blocks",
    ];
    let logged = LOGGED.lock().clone();
    for operation in operations {
        let line = format!("WARN workspace messaging relay called before fill: {operation}");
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
