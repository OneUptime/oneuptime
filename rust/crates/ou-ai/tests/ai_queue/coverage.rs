//! Which alerts join the investigation of another one instead of starting their own, what their
//! cards say then, and what becomes of them once it is over (#17977). Many at once:
//! [`crate::storms`].

use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use ou_ai::ai_rules::RuleEntity;
use ou_ai::remediation::post_remediation_feed_with_feeds;
use ou_ai::run_queue::{hand_off_settled_investigation, PROJECT_DAILY_LIMIT_REACHED};
use ou_ai::{InvestigationTriggerOutcome, QueueingSkip};
use ou_db_pg::workspace_messaging::{
    ChannelMembersNotAdded, PlaybookApproval, WorkspaceChannelNameSource, WorkspaceChannelsCreated,
    WorkspaceInviteReason, WorkspaceMessage, WorkspaceMessageBlocks, WorkspaceMessagesOfMany,
    WorkspaceMessaging, WorkspacePostedMessage, WorkspaceRecord, WorkspaceRecordChannel,
};
use ou_model_hooks::record_entries::RecordFeeds;
use ou_model_hooks::DashboardUrl;
use parking_lot::Mutex;
use serde_json::json;
use uuid::Uuid;

use crate::alerts::{AlertProject, Signal};
use crate::support::{fixture, Failure, TestResult};

impl AlertProject {
    /// Opens an alert and has it investigated: the alert, and whose investigation it joined.
    async fn arrives(&self, about: Signal<'_>) -> Result<(Uuid, Option<Uuid>), Failure> {
        let alert = self.alert(about).await?;
        Ok((alert, self.joins(alert).await?))
    }

    /// Whose investigation the alert joins; `None` when it starts its own.
    async fn joins(&self, alert: Uuid) -> Result<Option<Uuid>, Failure> {
        match self.investigate(alert).await? {
            InvestigationTriggerOutcome::Covered {
                covering_alert_id, ..
            } => Ok(Some(covering_alert_id)),
            InvestigationTriggerOutcome::Queued { .. } => Ok(None),
            other => Err(format!("neither joined nor queued: {other:?}").into()),
        }
    }

    /// An AI rule that investigates the alerts whose title matches `pattern`.
    async fn rule(&self, pattern: &str) -> Result<(), Failure> {
        sqlx::query(
            r#"INSERT INTO "AutoRemediationRule" (version, "projectId", name, "triggerEntityType", investigates, fixes, "titlePattern")
               VALUES (1, $1, $2, 'Alert', TRUE, FALSE, $2)"#,
        )
        .bind(self.fixture.project)
        .bind(pattern)
        .execute(&self.fixture.pool)
        .await?;
        Ok(())
    }
}

/// An alert about the CPU of `host`.
fn cpu_of(host: &str) -> Signal<'_> {
    Signal {
        criteria: Some("cpu"),
        host: Some(host),
        ..Signal::default()
    }
}

#[tokio::test]
async fn an_alert_joins_the_investigation_of_its_criteria_and_its_card_says_whose() -> TestResult {
    let project = ou_testkit::or_skip!(AlertProject::new().await?);
    let (first, joined) = project.arrives(cpu_of("web-1")).await?;
    assert_eq!(joined, None);
    let (second, joined) = project.arrives(cpu_of("web-2")).await?;
    assert_eq!(joined, Some(first));

    let run = project.run_of(first).await?;
    assert_eq!(run.covered, [second]);
    assert_eq!(project.runs().await?.len(), 1);
    assert_eq!(project.fixture.sent().await?, [run.id.to_string()]);
    // What fixes it waits for that investigation.
    let waits = Some("WaitingForInvestigation".to_string());
    assert_eq!(project.fix_stage(second).await?, waits);

    let decision = project.decision(second).await?.ok_or("a reason is kept")?;
    assert_eq!(decision["code"], "covered_by_investigation");
    assert_eq!(decision["facts"], json!({ "coveringAlertNumber": "ALT-1" }));
    assert!(
        decision["description"].as_str().is_some_and(|text| text
            .contains("OneUptime AI was already investigating alert ALT-1 of the same monitor")),
        "{decision}"
    );
    assert_eq!(project.decision(first).await?, None);

    // Asked about again, it is still covered by it, once.
    assert_eq!(project.joins(second).await?, Some(first));
    assert_eq!(project.run_of(first).await?.covered, [second]);
    Ok(())
}

#[tokio::test]
async fn an_alert_whose_report_would_be_another_starts_its_own_investigation() -> TestResult {
    let project = ou_testkit::or_skip!(AlertProject::new().await?);
    let host = Some("web-1");
    let (first, _) = project.arrives(cpu_of("web-1")).await?;
    let others = [
        // Another criteria of the monitor, and one of another monitor.
        Signal {
            criteria: Some("memory"),
            host,
            ..Signal::default()
        },
        Signal {
            monitor: Some(project.monitor("Queues").await?),
            ..cpu_of("web-1")
        },
        // No criteria opened them, and they are of two series.
        Signal {
            host,
            ..Signal::default()
        },
        Signal::default(),
    ];
    for other in others {
        assert_eq!(project.arrives(other).await?.1, None, "{other:?}");
    }
    // One without a monitor, and a private one, about what is investigated already.
    for change in [
        r#"UPDATE "Alert" SET "monitorId" = NULL WHERE "_id" = $1"#,
        r#"UPDATE "Alert" SET "isPrivate" = TRUE WHERE "_id" = $1"#,
    ] {
        let alert = project.alert(cpu_of("web-1")).await?;
        project.change_alert(alert, change).await?;
        assert_eq!(project.joins(alert).await?, None, "{change}");
    }
    // Without criteria, one series is one signal.
    let (_, joined) = project
        .arrives(Signal {
            host,
            ..Signal::default()
        })
        .await?;
    assert!(joined.is_some());

    // Nor does anything join a private alert's.
    let private = r#"UPDATE "Alert" SET "isPrivate" = TRUE WHERE "_id" = $1"#;
    project.change_alert(first, private).await?;
    assert_eq!(project.arrives(cpu_of("web-2")).await?.1, None);
    Ok(())
}

#[tokio::test]
async fn an_alert_of_an_episode_joins_its_own_monitor_s_investigation_first() -> TestResult {
    let project = ou_testkit::or_skip!(AlertProject::new().await?);
    let episode = Some(project.episode().await?);
    let queues = Some(project.monitor("Queues").await?);
    let (of_queues, joined) = project
        .arrives(Signal {
            monitor: queues,
            criteria: Some("depth"),
            host: None,
            episode,
        })
        .await?;
    assert_eq!(joined, None);
    let of_the_episode = Signal {
        episode,
        ..cpu_of("web-1")
    };
    assert_eq!(project.arrives(of_the_episode).await?.1, Some(of_queues));

    // Outside the episode, its monitor's criteria has an investigation of its own.
    let (outside, joined) = project.arrives(cpu_of("web-2")).await?;
    assert_eq!(joined, None);
    assert_eq!(project.arrives(of_the_episode).await?.1, Some(outside));
    Ok(())
}

#[tokio::test]
async fn another_series_joins_only_where_the_same_ai_rules_investigate_it() -> TestResult {
    let project = ou_testkit::or_skip!(AlertProject::new().await?);
    project.rule("high").await?;
    project.rule("on fire").await?;
    let (first, _) = project.arrives(cpu_of("web-1")).await?;
    assert_eq!(project.arrives(cpu_of("web-2")).await?.1, Some(first));

    let on_fire = r#"UPDATE "Alert" SET title = 'CPU is high and on fire' WHERE "_id" = $1"#;
    let other_rules = project.alert(cpu_of("web-3")).await?;
    project.change_alert(other_rules, on_fire).await?;
    assert_eq!(project.joins(other_rules).await?, None);
    // One of the first alert's own series is the same signal, whatever the rules say.
    let same_series = project.alert(cpu_of("web-1")).await?;
    project.change_alert(same_series, on_fire).await?;
    assert_eq!(project.joins(same_series).await?, Some(first));
    Ok(())
}

#[tokio::test]
async fn an_alert_joins_only_an_investigation_with_its_llm_provider() -> TestResult {
    let project = ou_testkit::or_skip!(AlertProject::new().await?);
    let (first, _) = project.arrives(cpu_of("web-1")).await?;
    let provider = r#"WITH provider AS (
                          INSERT INTO "LlmProvider" (version, name, slug, "llmType", "projectId")
                          SELECT 1, 'Own', 'own', 'OpenAI', "projectId" FROM "Alert" WHERE "_id" = $1
                          RETURNING "_id")
                      UPDATE "AIRun" SET "llmProviderId" = (SELECT "_id" FROM provider)
                       WHERE "triggeredByAlertId" = $1"#;
    project.change_alert(first, provider).await?;
    let (second, joined) = project.arrives(cpu_of("web-2")).await?;
    assert_eq!(joined, None);
    assert_eq!(project.arrives(cpu_of("web-3")).await?.1, Some(second));
    Ok(())
}

#[tokio::test]
async fn nothing_is_joined_where_somebody_reads_only_the_alerts_they_own() -> TestResult {
    let project = ou_testkit::or_skip!(AlertProject::new().await?);
    project.arrives(cpu_of("web-1")).await?;
    let team: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Team" (version, "projectId", name, slug)
           VALUES (1, $1, 'Restricted', 'restricted') RETURNING "_id""#,
    )
    .bind(project.fixture.project)
    .fetch_one(&project.fixture.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" (version, "projectId", "teamId", permission, scope, "isBlockPermission")
           VALUES (1, $1, $2, 'ReadAlert', 'Owned', FALSE)"#,
    )
    .bind(project.fixture.project)
    .bind(team)
    .execute(&project.fixture.pool)
    .await?;
    assert_eq!(project.arrives(cpu_of("web-1")).await?.1, None);
    assert_eq!(project.runs().await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn an_alert_a_rule_made_wait_has_an_investigation_of_its_own() -> TestResult {
    let project = ou_testkit::or_skip!(AlertProject::new().await?);
    project.arrives(cpu_of("web-1")).await?;
    let waited = project.alert(cpu_of("web-1")).await?;
    let outcome = project
        .fixture
        .starter()
        .investigate_new(project.fixture.project, RuleEntity::Alert, waited, Some(5))
        .await?;
    assert!(
        matches!(outcome, InvestigationTriggerOutcome::Queued { .. }),
        "{outcome:?}"
    );
    Ok(())
}

#[tokio::test]
async fn joining_needs_no_place_in_the_queue() -> TestResult {
    let project = ou_testkit::or_skip!(AlertProject::new().await?);
    let (first, _) = project.arrives(cpu_of("web-1")).await?;
    *project.fixture.ai.skip.lock() = Some(QueueingSkip {
        code: PROJECT_DAILY_LIMIT_REACHED,
        reason: "The project's daily limit is reached.".to_string(),
        budget: None,
    });
    assert_eq!(project.arrives(cpu_of("web-2")).await?.1, Some(first));

    let run = project.run_of(first).await?.id;
    project.set_run_status(run, "Completed").await?;
    let refused = project.alert(cpu_of("web-3")).await?;
    let outcome = project.investigate(refused).await?;
    assert!(!outcome.is_queued(), "{outcome:?}");
    let decision = project.decision(refused).await?.ok_or("a reason is kept")?;
    assert_eq!(decision["code"], PROJECT_DAILY_LIMIT_REACHED);
    Ok(())
}

#[tokio::test]
async fn an_alert_does_not_wait_for_ever_for_its_turn() -> TestResult {
    let project = ou_testkit::or_skip!(AlertProject::new().await?);
    // Another server holds its place in line, and never gives it back.
    let mut other_server = project.fixture.pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('InvestigationCoverage'), hashtext($1))")
        .bind(format!(
            "{}:{}:criteria:cpu",
            project.fixture.project, project.monitor
        ))
        .execute(&mut *other_server)
        .await?;
    let (alert, joined) = project.arrives(cpu_of("web-1")).await?;
    assert_eq!(joined, None);
    assert_eq!(project.runs().await?.len(), 1);
    // The next one joins that investigation without a place in line.
    assert_eq!(project.arrives(cpu_of("web-2")).await?.1, Some(alert));
    Ok(())
}

#[tokio::test]
async fn once_the_investigation_is_over_the_rules_fix_every_alert_it_covers() -> TestResult {
    let project = ou_testkit::or_skip!(AlertProject::new().await?);
    let (first, _) = project.arrives(cpu_of("web-1")).await?;
    let (second, joined) = project.arrives(cpu_of("web-2")).await?;
    assert_eq!(joined, Some(first));
    let run = project.run_of(first).await?.id;
    project.set_run_status(run, "Error").await?;
    hand_off_settled_investigation(&project.fixture.pool, run).await;
    let evaluated = Some("Evaluated".to_string());
    for alert in [first, second] {
        assert_eq!(project.fix_stage(alert).await?, evaluated);
    }
    Ok(())
}

#[tokio::test]
async fn only_the_alerts_that_joined_wait_for_an_investigation_a_rule_made_wait() -> TestResult {
    let project = ou_testkit::or_skip!(AlertProject::new().await?);
    let (first, _) = project.arrives(cpu_of("web-1")).await?;
    let waited = r#"UPDATE "AIRun" SET "ruleWaitMinutes" = 5 WHERE "triggeredByAlertId" = $1"#;
    project.change_alert(first, waited).await?;
    let (second, joined) = project.arrives(cpu_of("web-2")).await?;
    assert_eq!(joined, Some(first));
    let run = project.run_of(first).await?.id;
    project.set_run_status(run, "Completed").await?;
    let asked = hand_off_settled_investigation(&project.fixture.pool, run).await;
    assert!(asked.is_none(), "{asked:?}");
    // Its own alert was asked about when it was created, not now.
    assert_eq!(
        [
            project.fix_stage(first).await?,
            project.fix_stage(second).await?
        ],
        ["WaitingForInvestigation", "Evaluated"].map(|stage| Some(stage.to_string()))
    );
    Ok(())
}

#[derive(Debug, Default)]
struct RecordingWorkspaceMessaging {
    posted: Mutex<Vec<WorkspaceMessage>>,
}

#[async_trait]
impl WorkspaceMessaging for RecordingWorkspaceMessaging {
    async fn open_record_channels(
        &self,
        _record: &WorkspaceRecord,
        _name: &WorkspaceChannelNameSource,
        _is_private: bool,
    ) -> WorkspaceChannelsCreated {
        WorkspaceChannelsCreated::default()
    }

    async fn open_channels_for_rules_that_now_match(
        &self,
        _record: &WorkspaceRecord,
    ) -> Vec<WorkspaceRecordChannel> {
        Vec::new()
    }

    async fn note_members_not_added(
        &self,
        _record: &WorkspaceRecord,
        _members: &[ChannelMembersNotAdded],
    ) {
    }

    async fn post_message(&self, message: &WorkspaceMessage) -> Vec<WorkspacePostedMessage> {
        self.posted.lock().push(message.clone());
        Vec::new()
    }

    async fn post_messages_together(&self, _messages: &WorkspaceMessagesOfMany) {}

    async fn invite_users(
        &self,
        _record: &WorkspaceRecord,
        _user_ids: &[String],
        _reason: WorkspaceInviteReason,
    ) {
    }

    async fn invite_teams(&self, _record: &WorkspaceRecord, _team_ids: &[String]) {}

    async fn archive_record_channels(&self, _record: &WorkspaceRecord, _markdown: &str) {}

    async fn refresh_channel_topic(&self, _record: &WorkspaceRecord) {}

    async fn refresh_announcement_card(&self, _record: &WorkspaceRecord) {}

    fn refresh_on_call_policy_run_message(&self, _execution_log_id: &str) {}

    async fn post_playbook_approval(&self, _approval: &PlaybookApproval) -> usize {
        0
    }

    async fn refresh_playbook_approvals(&self, _project_id: &str, _run_id: &str) {}

    async fn refresh_kept_message_blocks(
        &self,
        _project_id: &str,
        _message_key: &str,
        _blocks: &[WorkspaceMessageBlocks],
    ) {
    }
}

/// What OneUptime AI writes about a fix of an incident reaches its chat channels too, and an
/// entry that cannot be written says so (#16411).
#[tokio::test]
async fn an_entry_about_a_fix_is_posted_to_the_chat_channels() -> TestResult {
    let f = ou_testkit::or_skip!(fixture().await?);
    let incident = f.incident("DB pool exhausted").await?;
    let recorder = Arc::new(RecordingWorkspaceMessaging::default());
    let feeds = RecordFeeds::new(
        DashboardUrl::new(true, "oneuptime.test"),
        Arc::clone(&recorder) as Arc<dyn WorkspaceMessaging>,
    );
    let post = async |incident: Uuid, entry: &'static str| {
        let at = Utc::now();
        post_remediation_feed_with_feeds(
            &f.pool,
            &feeds,
            f.project,
            Some(incident),
            None,
            None,
            entry,
            at,
        )
        .await
    };
    assert!(post(incident, "**Auto-remediation restarted deployment/api.**").await);
    let written: String = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed" WHERE "incidentId" = $1"#,
    )
    .bind(incident)
    .fetch_one(&f.pool)
    .await?;
    assert!(written.contains("restarted deployment/api"), "{written}");
    {
        let posted = recorder.posted.lock();
        assert_eq!(posted.len(), 1, "{posted:?}");
        assert_eq!(posted[0].record.id, incident.to_string());
        assert!(posted[0].markdown.contains("restarted deployment/api"));
    }
    assert!(!post(Uuid::new_v4(), "of no incident").await);
    Ok(())
}
