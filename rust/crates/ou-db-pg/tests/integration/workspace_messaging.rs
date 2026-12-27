//! What a record's hooks ask of the workspaces: the kinds a message names, as Node names
//! them (`fixtures/node_workspace_kinds.json`, from a ts-node run of Node's
//! `NotificationRuleEventType`, `WorkspaceType`, `NotificationRuleUpdateKind` and
//! `WorkspaceRecordChannels.getEventType`), and a relay that hands every call to the engine
//! the app fills it with.

use async_trait::async_trait;
use ou_db_pg::workspace_messaging::{
    ChannelMembersNotAdded, NewRecordPost, OnCallRunEnding, OnCallRunMessage, OnCallRunReader,
    PlaybookApproval, PlaybookApprovalEmailEvidence, PlaybookApprovalRendered, SloChanges,
    WaitingPosts, WorkspaceAccount, WorkspaceChannelNameSource, WorkspaceChannelToSkip,
    WorkspaceChannelsCreated, WorkspaceEventType, WorkspaceInviteReason, WorkspaceMention,
    WorkspaceMessage, WorkspaceMessageBlocks, WorkspaceMessageOfMany, WorkspaceMessagesOfMany,
    WorkspaceMessaging, WorkspaceMessagingRelay, WorkspacePostedMessage, WorkspaceRecord,
    WorkspaceRecordChannel, WorkspaceType, WorkspaceUpdateKind,
};
use parking_lot::Mutex;
use serde_json::Value;
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const KINDS: &str = include_str!("../fixtures/node_workspace_kinds.json");
const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const SLO: &str = "33333333-3333-4333-8333-333333333333";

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

fn texts(value: &Value) -> Result<Vec<&str>, String> {
    value
        .as_array()
        .ok_or("not a list")?
        .iter()
        .map(|item| item.as_str().ok_or_else(|| format!("{item} is no text")))
        .collect()
}

#[test]
fn the_kinds_are_written_as_node_writes_them() -> TestResult {
    let fixture: Value = serde_json::from_str(KINDS)?;
    let event_types = fixture["eventTypes"].as_array().ok_or("eventTypes")?;
    assert_eq!(event_types.len(), WorkspaceEventType::ALL.len());
    for (kind, node) in WorkspaceEventType::ALL.into_iter().zip(event_types) {
        assert_eq!(Some(kind.as_str()), node["value"].as_str(), "{node}");
        assert_eq!(WorkspaceEventType::from_value(kind.as_str()), Some(kind));
        assert_eq!(
            Some(kind.has_record_channels()),
            node["hasRecordChannels"].as_bool(),
            "{node}"
        );
    }
    assert_eq!(
        WorkspaceType::ALL.map(WorkspaceType::as_str).to_vec(),
        texts(&fixture["workspaceTypes"])?
    );
    for kind in WorkspaceType::ALL {
        assert_eq!(WorkspaceType::from_value(kind.as_str()), Some(kind));
    }
    assert_eq!(
        WorkspaceUpdateKind::ALL
            .map(WorkspaceUpdateKind::as_str)
            .to_vec(),
        texts(&fixture["updateKinds"])?
    );
    for kind in WorkspaceUpdateKind::ALL {
        assert_eq!(WorkspaceUpdateKind::from_value(kind.as_str()), Some(kind));
    }
    // Read exactly as Node writes them.
    assert_eq!(WorkspaceEventType::from_value("incident"), None);
    assert_eq!(WorkspaceType::from_value("Microsoft Teams"), None);
    assert_eq!(WorkspaceUpdateKind::from_value("created"), None);
    Ok(())
}

/// An engine that keeps what it was asked, and answers with something of its own.
#[derive(Debug, Default)]
struct Recording {
    asked: Mutex<Vec<String>>,
}

impl Recording {
    fn ask(&self, what: String) {
        self.asked.lock().push(what);
    }
}

fn channel() -> WorkspaceRecordChannel {
    let mut channel = WorkspaceRecordChannel::new(WorkspaceType::Slack, "C0123", "incident-7");
    channel.notification_rule_ids = vec!["rule-1".to_string()];
    channel
}

#[async_trait]
impl WorkspaceMessaging for Recording {
    async fn open_record_channels(
        &self,
        record: &WorkspaceRecord,
        name: &WorkspaceChannelNameSource,
        is_private: bool,
    ) -> WorkspaceChannelsCreated {
        self.ask(format!("open {} {name:?} {is_private}", record.id));
        let not_added = ChannelMembersNotAdded::new(
            WorkspaceType::Slack,
            vec![channel()],
            vec!["user-1".to_string()],
        );
        WorkspaceChannelsCreated::new(vec![channel()], vec![not_added])
    }

    async fn open_channels_for_rules_that_now_match(
        &self,
        record: &WorkspaceRecord,
    ) -> Vec<WorkspaceRecordChannel> {
        self.ask(format!("now match {}", record.id));
        vec![channel()]
    }

    async fn note_members_not_added(
        &self,
        record: &WorkspaceRecord,
        members: &[ChannelMembersNotAdded],
    ) {
        self.ask(format!("not added {} {}", record.id, members.len()));
    }

    async fn post_message(&self, message: &WorkspaceMessage) -> Vec<WorkspacePostedMessage> {
        self.ask(format!("post {}", message.markdown));
        let mut posted = WorkspacePostedMessage::new(WorkspaceType::MicrosoftTeams, "19:x", "m-1");
        posted.team_id = Some("team".to_string());
        vec![posted]
    }

    async fn post_held_messages(&self, record: &WorkspaceRecord) -> Result<(), String> {
        self.ask(format!("post what waits for {}", record.id));
        Ok(())
    }

    async fn post_messages_together(&self, messages: &WorkspaceMessagesOfMany) {
        self.ask(format!("together {}", messages.messages.len()));
    }

    async fn announce_record(&self, new: &NewRecordPost<'_>) -> Result<(), String> {
        self.ask(format!("announce {} {}", new.record.id, new.is_last_try));
        Err("not yet".to_string())
    }

    async fn post_waiting(
        &self,
        waiting: WaitingPosts<'_>,
        is_last_try: bool,
    ) -> Result<(), String> {
        self.ask(format!("post {waiting:?} {is_last_try}"));
        Ok(())
    }

    async fn draw_on_call_run_later(&self, run_id: &str) {
        self.ask(format!("run {run_id} later"));
    }

    async fn start_video_calls_for_record(&self, record: &WorkspaceRecord) -> Result<(), String> {
        self.ask(format!("calls of {}", record.id));
        Ok(())
    }

    async fn connected_workspaces(&self, project_id: &str) -> Vec<WorkspaceType> {
        self.ask(format!("connected {project_id}"));
        vec![WorkspaceType::Matrix]
    }

    async fn account_in_workspace(
        &self,
        _project_id: &str,
        user_id: &str,
        workspace_type: WorkspaceType,
    ) -> Option<WorkspaceAccount> {
        self.ask(format!("account {user_id} {}", workspace_type.as_str()));
        Some(WorkspaceAccount::default())
    }

    async fn invite_users(
        &self,
        record: &WorkspaceRecord,
        user_ids: &[String],
        reason: WorkspaceInviteReason,
    ) {
        self.ask(format!("invite {} {user_ids:?} {reason:?}", record.id));
    }

    async fn invite_teams(&self, record: &WorkspaceRecord, team_ids: &[String]) {
        self.ask(format!("teams {} {team_ids:?}", record.id));
    }

    async fn archive_record_channels(&self, record: &WorkspaceRecord, markdown: &str) {
        self.ask(format!("archive {} {markdown}", record.id));
    }

    async fn refresh_channel_topic(&self, record: &WorkspaceRecord) {
        self.ask(format!("topic {}", record.id));
    }

    async fn refresh_announcement_card(&self, record: &WorkspaceRecord) {
        self.ask(format!("card {}", record.id));
    }

    async fn draw_on_call_run(
        &self,
        project_id: &str,
        run_id: &str,
        reader: &dyn OnCallRunReader,
    ) -> Result<(), String> {
        let told = reader.read_run(None).await?;
        self.ask(format!("run {run_id} of {project_id}: {}", told.is_some()));
        Ok(())
    }

    async fn post_playbook_approval(&self, approval: &PlaybookApproval) -> usize {
        self.ask(format!(
            "approval {} {}",
            approval.run_id, approval.step_index
        ));
        2
    }

    async fn render_playbook_approval(
        &self,
        approval: &PlaybookApproval,
        languages: &[&str],
    ) -> Option<PlaybookApprovalRendered> {
        self.ask(format!(
            "draw approval {} in {languages:?}",
            approval.run_id
        ));
        Some(drawn_approval())
    }

    async fn refresh_playbook_approvals(&self, project_id: &str, run_id: &str) {
        self.ask(format!("approvals {project_id} {run_id}"));
    }
}

/// What the engine draws for a step that waits for an approval.
fn drawn_approval() -> PlaybookApprovalRendered {
    PlaybookApprovalRendered {
        email: PlaybookApprovalEmailEvidence {
            action: "Block two addresses".to_string(),
            targets: vec!["192.0.2.1".to_string(), "192.0.2.2".to_string()],
            left_alone: Vec::new(),
            evidence: Vec::new(),
            undo: "Lift the blocks".to_string(),
            approval_url: "https://oneuptime.example.com/approve".to_string(),
        },
        direct_messages: Vec::new(),
    }
}

#[tokio::test]
async fn a_relay_hands_every_call_to_the_engine_it_is_filled_with() -> TestResult {
    let relay = WorkspaceMessagingRelay::new();
    let shared = relay.clone();
    let record = WorkspaceRecord::new(PROJECT, WorkspaceEventType::Incident, "incident-7");
    let mut message = WorkspaceMessage::new(record.clone(), "**Incident 7** was declared.");
    message.blocks = vec![WorkspaceMessageBlocks::CreatedCard];
    message.update_kinds = Some(vec![WorkspaceUpdateKind::Created]);
    message.except_channel = Some(WorkspaceChannelToSkip {
        workspace_type: WorkspaceType::Slack,
        channel_id: "C0123".to_string(),
    });
    message.mentions_by_workspace_type = vec![(
        WorkspaceType::Slack,
        vec![WorkspaceMention {
            text: "<@U1>".to_string(),
            workspace_user_id: "U1".to_string(),
            name: "Ana Lee".to_string(),
        }],
    )];

    // Before the app fills it, nothing is posted.
    assert!(!relay.is_filled());
    assert!(relay.post_message(&message).await.is_empty());
    assert!(relay.connected_workspaces(PROJECT).await.is_empty());

    let engine = Arc::new(Recording::default());
    assert!(shared.fill(engine.clone()));
    assert!(relay.is_filled());
    assert!(!relay.fill(Arc::new(Recording::default())));

    let name = WorkspaceChannelNameSource::Named {
        name: "Checkout API".to_string(),
    };
    let created = relay.open_record_channels(&record, &name, true).await;
    assert_eq!(created.channels, vec![channel()]);
    assert_eq!(created.members_not_added[0].user_ids, vec!["user-1"]);
    assert_eq!(
        relay.open_channels_for_rules_that_now_match(&record).await,
        vec![channel()]
    );
    relay
        .note_members_not_added(&record, &created.members_not_added)
        .await;
    let posted = relay.post_message(&message).await;
    assert_eq!(
        (posted[0].message_id.as_str(), posted[0].team_id.as_deref()),
        ("m-1", Some("team"))
    );
    assert_eq!(relay.post_held_messages(&record).await, Ok(()));
    relay
        .post_messages_together(&WorkspaceMessagesOfMany {
            messages: vec![WorkspaceMessageOfMany {
                message: message.clone(),
                say_together_as: "declared".to_string(),
                heading: "{count} incidents declared:".to_string(),
                line: "Incident 7".to_string(),
            }],
            ..WorkspaceMessagesOfMany::default()
        })
        .await;
    assert_eq!(
        relay.connected_workspaces(PROJECT).await,
        vec![WorkspaceType::Matrix]
    );
    assert_eq!(
        relay
            .account_in_workspace(PROJECT, "user-1", WorkspaceType::Slack)
            .await,
        Some(WorkspaceAccount::default())
    );
    relay
        .invite_users(
            &record,
            &["user-1".to_string()],
            WorkspaceInviteReason::OnCall,
        )
        .await;
    relay.invite_teams(&record, &["team-1".to_string()]).await;
    relay.archive_record_channels(&record, "Resolved.").await;
    relay.refresh_channel_topic(&record).await;
    relay.refresh_announcement_card(&record).await;
    relay
        .draw_on_call_run(PROJECT, "run-1", &NothingToTell)
        .await?;
    let approval = PlaybookApproval {
        project_id: PROJECT.to_string(),
        run_id: "run-1".to_string(),
        step_index: 3,
    };
    assert_eq!(relay.post_playbook_approval(&approval).await, 2);
    assert_eq!(
        relay
            .render_playbook_approval(&approval, &["en", "de"])
            .await,
        Some(drawn_approval())
    );
    relay.refresh_playbook_approvals(PROJECT, "run-1").await;
    let new = NewRecordPost {
        record: &record,
        channels_named_from: Some(&name),
        is_private: false,
        created: Some(&message),
        is_last_try: true,
    };
    assert_eq!(relay.announce_record(&new).await, Err("not yet".into()));
    let waiting = WaitingPosts::Owed("a line");
    assert_eq!(relay.post_waiting(waiting, true).await, Ok(()));
    relay.draw_on_call_run_later("run-1").await;
    assert_eq!(relay.start_video_calls_for_record(&record).await, Ok(()));

    assert_eq!(
        engine.asked.lock().clone(),
        vec![
            "open incident-7 Named { name: \"Checkout API\" } true",
            "now match incident-7",
            "not added incident-7 1",
            "post **Incident 7** was declared.",
            "post what waits for incident-7",
            "together 1",
            "connected 11111111-1111-4111-8111-111111111111",
            "account user-1 Slack",
            "invite incident-7 [\"user-1\"] OnCall",
            "teams incident-7 [\"team-1\"]",
            "archive incident-7 Resolved.",
            "topic incident-7",
            "card incident-7",
            "run run-1 of 11111111-1111-4111-8111-111111111111: false",
            "approval run-1 3",
            "draw approval run-1 in [\"en\", \"de\"]",
            "approvals 11111111-1111-4111-8111-111111111111 run-1",
            "announce incident-7 true",
            "post Owed(\"a line\") true",
            "run run-1 later",
            "calls of incident-7",
        ]
    );
    Ok(())
}

#[test]
fn an_slo_record_carries_what_moved_for_it() {
    let changes = SloChanges {
        policy_changes: vec!["Deployments frozen".to_string()],
        status_change: Some("Budget exhausted".to_string()),
    };
    let record = WorkspaceRecord::new(PROJECT, WorkspaceEventType::ServiceLevelObjective, SLO)
        .with_slo_changes(changes.clone());
    assert_eq!(record.slo_changes, changes);
    assert!(!record.event_type.has_record_channels());
    assert_eq!(
        WorkspaceRecord::new(PROJECT, WorkspaceEventType::Monitor, "m").slo_changes,
        SloChanges::default()
    );
}

/// A message about many records counts them in its heading and names the first twenty, as
/// Node's `getMarkdownOfMany` did: only the heading's first `{count}`, so a name that has the
/// word in it is left as it is.
#[test]
fn a_message_of_many_names_twenty_and_counts_the_rest() {
    let record = WorkspaceRecord::new(PROJECT, WorkspaceEventType::Monitor, "m");
    let said: Vec<WorkspaceMessageOfMany> = (1..=23)
        .map(|n| WorkspaceMessageOfMany {
            message: WorkspaceMessage::new(record.clone(), format!("Monitor {n} alone")),
            say_together_as: "offline".to_string(),
            heading: "🔴 Changed the State of **{count} Monitors** to **{count}**:".to_string(),
            line: format!("[Monitor {n}](https://ou.test/{n})"),
        })
        .collect();
    let all: Vec<&WorkspaceMessageOfMany> = said.iter().collect();

    let markdown = WorkspaceMessageOfMany::markdown_of(&all);
    assert!(
        markdown.starts_with(
            "🔴 Changed the State of **23 Monitors** to **{count}**:\n- [Monitor 1](https://ou.test/1)\n"
        ),
        "{markdown}"
    );
    assert!(
        markdown.ends_with("- [Monitor 20](https://ou.test/20)\n\n_And 3 more._"),
        "{markdown}"
    );
    assert!(!markdown.contains("Monitor 21"), "{markdown}");

    assert_eq!(
        WorkspaceMessageOfMany::markdown_of(&all[..2]),
        "🔴 Changed the State of **2 Monitors** to **{count}**:\n\
         - [Monitor 1](https://ou.test/1)\n\
         - [Monitor 2](https://ou.test/2)"
    );
    assert_eq!(WorkspaceMessageOfMany::markdown_of(&[]), "");
}
