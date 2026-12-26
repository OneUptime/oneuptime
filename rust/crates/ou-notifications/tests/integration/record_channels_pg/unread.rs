//! What is asked of a record's chats while the database does not answer for a moment (#18848): it
//! is done as soon as it can be, once, in the order it was asked for, and what could not be done
//! in all its job's runs is in Notification Logs.

use super::*;
use ou_db_pg::workspace_messaging::{
    NewRecordPost, WaitingPosts, WorkspaceMessageOfMany, WorkspaceMessagesOfMany, OWED_POSTS_JOB,
    TRIES_OF_OWED_POSTS,
};

/// What a message in a chat goes by: the project's connections, its rules, and the record.
const CONNECTIONS: &str = "WorkspaceProjectAuthToken";
const RULES: &str = "WorkspaceNotificationRule";
const RECORD: &str = "Incident";

const POST: &str = "/api/chat.postMessage";

impl World {
    /// A project whose rule has `rule` in Slack, and an incident of it.
    async fn with_incident(rule: Value) -> TestResult<Option<(Self, WorkspaceRecord)>> {
        let Some(world) = Self::new().await? else {
            return Ok(None);
        };
        world.connect("Slack").await?;
        world.rule("Slack", rule).await?;
        let incident = world.incident("Checkout is down").await?;
        Ok(Some((world, incident)))
    }

    /// Nothing can read `table` until it comes back.
    async fn goes_away(&self, table: &str) -> TestResult {
        self.execute(format!(r#"ALTER TABLE "{table}" RENAME TO "{table}Away""#))
            .await
    }

    async fn comes_back(&self, table: &str) -> TestResult {
        self.execute(format!(r#"ALTER TABLE "{table}Away" RENAME TO "{table}""#))
            .await
    }

    /// Tells the chats of a new incident, as its follow-up job does.
    async fn announce(&self, incident: &WorkspaceRecord, is_last_try: bool) -> Result<(), String> {
        let name = WorkspaceChannelNameSource::Numbered {
            number: 42,
            number_with_prefix: Some("INC-42".to_string()),
        };
        let card = created(incident, "#### 🚨 Incident INC-42 Created:");
        let new = NewRecordPost {
            record: incident,
            channels_named_from: Some(&name),
            is_private: false,
            created: Some(&card),
            is_last_try,
        };
        self.engine.announce_record(&new).await
    }

    /// Has the incident's follow-up job wait, for what is said of it to wait for its card.
    async fn is_followed_up(&self, incident: &WorkspaceRecord) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "idempotency_key")
               VALUES ($1, '{"jobName": "RecordCreatedFollowUp"}', 'running', $2)"#,
        )
        .bind(RECORD_FOLLOW_UP_QUEUE)
        .bind(record_created_follow_up_key(incident).ok_or("no key")?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Says something about the incident: in how many places it was posted at once.
    async fn say(&self, incident: &WorkspaceRecord, said: &str) -> usize {
        let mut message = WorkspaceMessage::new(incident.clone(), said);
        message.update_kinds = Some(vec![WorkspaceUpdateKind::StateChanges]);
        self.engine.post_message(&message).await.len()
    }

    /// The key of the job that is to do what is owed to the chats, once it holds `count` things.
    async fn owed(&self, count: i32) -> TestResult<String> {
        for _ in 0..400 {
            let line: Option<String> = sqlx::query_scalar(
                r#"SELECT "idempotency_key" FROM "ou_jobs"
                   WHERE "queue" = $1 AND "status" = 'queued' AND "max_attempts" = $2
                     AND "payload"->>'jobName' = $3
                     AND jsonb_array_length("payload"->'held') = $4"#,
            )
            .bind(RECORD_FOLLOW_UP_QUEUE)
            .bind(TRIES_OF_OWED_POSTS)
            .bind(OWED_POSTS_JOB)
            .bind(count)
            .fetch_optional(&self.pool)
            .await?;
            if let Some(line) = line {
                return Ok(line);
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        Err(format!("no job holds {count} that are owed").into())
    }

    async fn do_owed(&self, line: &str, is_last_try: bool) -> Result<(), String> {
        let waiting = WaitingPosts::Owed(line);
        self.engine.post_waiting(waiting, is_last_try).await
    }

    /// The channels Slack was posted in.
    fn places(&self) -> Vec<Value> {
        let posts = self.sent(POST).into_iter();
        posts.map(|post| post["channel"].clone()).collect()
    }

    /// What Slack was told.
    fn said(&self) -> Vec<String> {
        self.sent(POST).iter().map(words).collect()
    }
}

/// A rule that posts in #ops.
fn in_ops() -> Value {
    json!({ "shouldPostToExistingChannel": true, "existingChannelNames": "#ops" })
}

/// A new incident is told to its chats once all that this goes by can be read: its channel is
/// opened once, and each place has one card.
#[tokio::test]
async fn a_new_incident_is_told_to_each_place_once() -> TestResult {
    let mut rule = in_ops();
    rule["shouldCreateNewChannel"] = json!(true);
    rule["newChannelTemplateName"] = json!("inc-");
    let Some((world, incident)) = World::with_incident(rule).await? else {
        return Ok(());
    };
    for table in [CONNECTIONS, RULES, RECORD] {
        world.goes_away(table).await?;
        let announced = world.announce(&incident, false).await;
        world.comes_back(table).await?;
        assert!(announced.is_err(), "{table}");
        assert_eq!(world.call_count(), 0, "{table}");
    }
    assert_eq!(world.logs().await?, Vec::<String>::new());

    world.announce(&incident, false).await?;
    assert_eq!(world.sent("/api/conversations.create").len(), 1);
    let own = world.channels_kept(&incident).await?[0]["id"].clone();
    assert_eq!(world.places(), [own.clone(), json!("C_OPS")]);

    // A run of the job that does not know of the one before it finds what that one did.
    world.forget_calls();
    world.announce(&incident, false).await?;
    assert_eq!(world.places(), Vec::<Value>::new());
    world
        .execute(r#"DELETE FROM "WorkspaceLiveMessage" WHERE "channelId" = 'C_OPS'"#.to_string())
        .await?;
    world.announce(&incident, false).await?;
    assert_eq!(world.places(), ["C_OPS"]);
    assert!(world.sent("/api/conversations.create").is_empty());
    Ok(())
}

/// What is said of a new incident waits for its card, stays where it waits while it cannot be
/// posted, and is posted in its order.
#[tokio::test]
async fn what_waits_for_the_card_is_posted_in_its_order() -> TestResult {
    let Some((world, incident)) = World::with_incident(in_ops()).await? else {
        return Ok(());
    };
    world.is_followed_up(&incident).await?;
    let waiting = WaitingPosts::OfNewRecord(&incident);
    for said in ["First.", "Second."] {
        assert_eq!(world.say(&incident, said).await, 0);
    }
    world.announce(&incident, false).await?;
    world.forget_calls();
    for table in [CONNECTIONS, RULES, RECORD] {
        world.goes_away(table).await?;
        let posted = world.engine.post_waiting(waiting, false).await;
        world.comes_back(table).await?;
        assert!(posted.is_err(), "{table}");
    }
    assert_eq!(world.say(&incident, "Third.").await, 0);
    assert_eq!(world.said(), Vec::<String>::new());

    world.engine.post_waiting(waiting, false).await?;
    assert_eq!(world.said(), ["First.", "Second.", "Third."]);
    assert_eq!(world.say(&incident, "Fourth.").await, 1);
    Ok(())
}

/// A message that cannot be posted when it is made is left to a job, and what is said of the
/// incident meanwhile waits behind it.
#[tokio::test]
async fn a_message_that_cannot_be_posted_yet_is_left_to_a_job() -> TestResult {
    let Some((world, incident)) = World::with_incident(in_ops()).await? else {
        return Ok(());
    };
    for table in [CONNECTIONS, RULES, RECORD] {
        world.forget_calls();
        world.goes_away(table).await?;
        let at_once = world.say(&incident, "First.").await;
        let line = world.owed(1).await?;
        let early = world.do_owed(&line, false).await;
        world.comes_back(table).await?;
        assert_eq!((at_once, early.is_err()), (0, true), "{table}");
        assert_eq!(world.say(&incident, "Second.").await, 0, "{table}");
        assert_eq!(world.owed(2).await?, line);
        assert_eq!(world.said(), Vec::<String>::new(), "{table}");

        world.do_owed(&line, false).await?;
        assert_eq!(world.said(), ["First.", "Second."], "{table}");
        assert_eq!(world.say(&incident, "Third.").await, 1, "{table}");
        world
            .execute(r#"DELETE FROM "ou_jobs""#.to_string())
            .await?;
    }
    Ok(())
}

/// While the jobs cannot be read either, a message waits on its server, and what is said after it
/// behind it.
#[tokio::test]
async fn a_message_waits_until_the_job_queue_takes_it() -> TestResult {
    let Some((world, incident)) = World::with_incident(in_ops()).await? else {
        return Ok(());
    };
    world.goes_away("ou_jobs").await?;
    for said in ["First.", "Second."] {
        assert_eq!(world.say(&incident, said).await, 0);
    }
    world.comes_back("ou_jobs").await?;
    let line = world.owed(2).await?;
    world.do_owed(&line, false).await?;
    assert_eq!(world.said(), ["First.", "Second."]);
    Ok(())
}

/// The incidents that one change moved are told together, once they can be.
#[tokio::test]
async fn messages_about_several_incidents_are_told_together_later() -> TestResult {
    let Some((world, incident)) = World::with_incident(in_ops()).await? else {
        return Ok(());
    };
    world
        .execute(format!(
            r#"UPDATE "Incident" SET "incidentNumber" = 41, "incidentNumberWithPrefix" = 'INC-41'
               WHERE "_id" = '{}'"#,
            incident.id
        ))
        .await?;
    let other = world.incident("Search is slow").await?;
    let moved = |record: &WorkspaceRecord, name: &str| WorkspaceMessageOfMany {
        message: WorkspaceMessage::new(record.clone(), format!("{name} alone was resolved")),
        say_together_as: "resolved".to_string(),
        heading: "Resolved **{count} Incidents**:".to_string(),
        line: format!("incident {name}"),
    };
    let told = WorkspaceMessagesOfMany {
        messages: vec![moved(&incident, "INC-41"), moved(&other, "INC-42")],
        ..WorkspaceMessagesOfMany::default()
    };
    world.goes_away(RULES).await?;
    world.engine.post_messages_together(&told).await;
    let line = world.owed(1).await?;
    world.comes_back(RULES).await?;
    assert_eq!(world.said(), Vec::<String>::new());

    world.do_owed(&line, false).await?;
    let said = world.said();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("2 Incidents"), "{said:?}");
    assert!(said[0].contains("incident INC-41") && said[0].contains("incident INC-42"));
    Ok(())
}

/// Who joined an incident is invited, and its channel archived, once that can be done: after what
/// still waits to be posted there.
#[tokio::test]
async fn a_channel_is_archived_after_what_waits_for_it() -> TestResult {
    let rule = json!({
        "shouldCreateNewChannel": true, "newChannelTemplateName": "inc-",
        "shouldInviteOwnersToNewChannel": true, "archiveChannelAutomatically": true,
    });
    let Some((world, incident)) = World::with_incident(rule).await? else {
        return Ok(());
    };
    let ana = world
        .person("Ana Lee", "ana@acme.test", Some("U_ANA"))
        .await?;
    world.announce(&incident, false).await?;
    world.forget_calls();

    world.goes_away(CONNECTIONS).await?;
    assert_eq!(world.say(&incident, "Ana owns it.").await, 0);
    let engine = &world.engine;
    engine
        .invite_users(&incident, &[ana.to_string()], WorkspaceInviteReason::Owners)
        .await;
    engine.archive_record_channels(&incident, "Resolved.").await;
    let line = world.owed(3).await?;
    world.comes_back(CONNECTIONS).await?;

    world.do_owed(&line, false).await?;
    let done = [
        "chat.postMessage",
        "conversations.invite",
        "conversations.archive",
    ];
    let calls: Vec<String> = world
        .calls("/api/")
        .into_iter()
        .map(|call| call.path.trim_start_matches("/api/").to_string())
        .filter(|call| done.contains(&call.as_str()))
        .collect();
    assert_eq!(calls, [done[0], done[1], done[0], done[2]]);
    assert_eq!(world.said(), ["Ana owns it.", "Resolved."]);
    Ok(())
}

/// What could not be posted in all its job's runs is in Notification Logs with the reason, and
/// holds back nothing behind it.
#[tokio::test]
async fn what_is_given_up_is_in_notification_logs() -> TestResult {
    let Some((world, incident)) = World::with_incident(in_ops()).await? else {
        return Ok(());
    };
    world.goes_away(RULES).await?;
    assert!(world.announce(&incident, true).await.is_err());
    assert_eq!(world.say(&incident, "First.").await, 0);
    let line = world.owed(1).await?;
    world.do_owed(&line, true).await?;
    world.comes_back(RULES).await?;
    let not_sent =
        "SendMessage Error : OneUptime could not read the project's notification rules, \
                    so this message was not sent.";
    assert_eq!(world.logs().await?, [not_sent, not_sent]);
    assert_eq!(world.say(&incident, "Second.").await, 1);
    Ok(())
}

/// The projects' jobs in the queue of new records take turns, and so does what is owed to a chat.
#[tokio::test]
async fn what_is_owed_has_its_projects_next_turn() -> TestResult {
    let Some((world, incident)) = World::with_incident(in_ops()).await? else {
        return Ok(());
    };
    sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "priority")
           VALUES ($1, jsonb_build_object('data', jsonb_build_object('projectId', $2::text)),
                   'queued', -7)"#,
    )
    .bind(RECORD_FOLLOW_UP_QUEUE)
    .bind(&incident.project_id)
    .execute(&world.pool)
    .await?;
    world.goes_away(CONNECTIONS).await?;
    assert_eq!(world.say(&incident, "First.").await, 0);
    let line = world.owed(1).await?;
    let turn: i32 =
        sqlx::query_scalar(r#"SELECT "priority" FROM "ou_jobs" WHERE "idempotency_key" = $1"#)
            .bind(&line)
            .fetch_one(&world.pool)
            .await?;
    assert_eq!(turn, -8);
    Ok(())
}

/// A project without a chat is asked for its connections, and for nothing else.
#[tokio::test]
async fn a_project_without_a_chat_is_asked_nothing_else() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let incident = world.incident("Checkout is down").await?;
    for table in [RULES, RECORD] {
        world.goes_away(table).await?;
    }
    world.announce(&incident, false).await?;
    assert_eq!(world.say(&incident, "First.").await, 0);
    let engine = &world.engine;
    engine.archive_record_channels(&incident, "Resolved.").await;
    // A project's connections come first: one that has none owes nothing.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let jobs: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "ou_jobs""#)
        .fetch_one(&world.pool)
        .await?;
    assert_eq!((jobs, world.call_count()), (0, 0));
    Ok(())
}

/// The message of an on-call run that could not be drawn is drawn by one job, however often it is
/// asked for meanwhile.
#[tokio::test]
async fn a_run_s_message_is_drawn_by_one_job() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let run = Uuid::new_v4().to_string();
    for _ in 0..3 {
        world.engine.draw_on_call_run_later(&run).await;
    }
    let mut jobs: Vec<Value> = Vec::new();
    for _ in 0..8 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        jobs = sqlx::query_scalar(r#"SELECT "payload" FROM "ou_jobs""#)
            .fetch_all(&world.pool)
            .await?;
    }
    assert_eq!(jobs.len(), 1, "{jobs:?}");
    assert_eq!(jobs[0]["jobName"], OWED_POSTS_JOB);
    assert_eq!(jobs[0]["data"], json!({ "runId": run }));
    Ok(())
}
