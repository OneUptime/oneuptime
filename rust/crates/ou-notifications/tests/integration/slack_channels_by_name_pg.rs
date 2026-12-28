//! A Slack channel a rule names is looked for once and kept, whatever else the workspace has;
//! one that is gone is looked for again; and a message Slack asks to send later is sent later
//! (#16931). On a fresh copy of the schema (`OU_TEST_PG_URL`; skipped without it).

use std::time::{Duration, Instant};

use ou_db_pg::workspace_messaging::{WaitingPosts, WorkspaceMessaging, WorkspaceType};
use ou_notifications::workspace_bot_posts::{BotPost, PostBlock};
use uuid::Uuid;

use super::workspace_broken_posts_pg::{created, note, TestResult, World};

impl World {
    /// The Slack channels there are, by their ids and names.
    fn slack_has(&self, channels: impl IntoIterator<Item = (String, String)>) {
        self.workspaces.lock().slack_channels = channels.into_iter().collect();
    }

    /// The pages of channels Slack was asked for since the last time.
    fn pages_listed(&self) -> usize {
        self.asked_for("/api/conversations.list")
            .iter()
            .inspect(|page| assert!(page.contains(r#""limit":"999""#), "{page}"))
            .count()
    }

    /// The channels Slack was asked to post in since the last time.
    fn posted_in(&self) -> Vec<String> {
        self.asked_for("/api/chat.postMessage")
            .iter()
            .filter_map(|request| request.split_once(r#""channel":""#)?.1.split('"').next())
            .map(str::to_string)
            .collect()
    }

    fn asked_for(&self, path: &str) -> Vec<String> {
        let asked = &mut self.workspaces.lock().asked;
        let is_of_path = |request: &String| request.starts_with(&format!("POST {path} "));
        let found = asked.iter().filter(|it| is_of_path(it)).cloned().collect();
        asked.retain(|request| !is_of_path(request));
        found
    }

    /// The channel the project's connection keeps under a name.
    async fn kept(&self, project: Uuid, name: &str) -> TestResult<Option<String>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "miscData" #>> ARRAY['channelCache', $2, 'id']
               FROM "WorkspaceProjectAuthToken" WHERE "projectId" = $1"#,
        )
        .bind(project)
        .bind(name)
        .fetch_one(&self.pool)
        .await?)
    }

    /// What Notification Logs say of each message: the channel it was sent to, or why it was not.
    async fn log(&self, project: Uuid) -> TestResult<Vec<(String, String)>> {
        Ok(sqlx::query_as(
            r#"SELECT "status", CASE "status" WHEN 'Success' THEN "channelId"
                                               ELSE "statusMessage" END
               FROM "WorkspaceNotificationLog" WHERE "projectId" = $1 ORDER BY "createdAt""#,
        )
        .bind(project)
        .fetch_all(&self.pool)
        .await?)
    }
}

fn channel(id: &str, name: &str) -> (String, String) {
    (id.to_string(), name.to_string())
}

fn sent_to(channel: &str) -> (String, String) {
    ("Success".to_string(), channel.to_string())
}

#[tokio::test]
async fn a_channel_among_thousands_is_looked_for_once_and_every_message_reaches_it() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let project = world.project("Acme").await?;
    world.connect(project, "Slack", "xoxb-acme").await?;
    world.rule(project, "Slack", "Alerts").await?;
    let others = (0..2_403).map(|n| (format!("C{n:04}"), format!("team-{n}")));
    world.slack_has(others.chain([channel("C_ALERTS", "alerts")]));

    // Created, four notes, resolved, a last note: 2,404 channels are three pages, read once.
    let engine = world.engine();
    let incident = world.incident(project).await?;
    engine.post_message(&created(&incident)).await;
    for _ in 0..6 {
        engine.post_message(&note(&incident)).await;
    }
    assert_eq!(world.pages_listed(), 3);
    assert_eq!(world.posted_in(), vec!["C_ALERTS"; 7]);
    assert_eq!(world.log(project).await?, vec![sent_to("C_ALERTS"); 7]);
    assert_eq!(
        world.kept(project, "alerts").await?.as_deref(),
        Some("C_ALERTS")
    );

    // A channel read on the way to another is kept too, for the same message as well.
    let globex = world.project("Globex").await?;
    world.connect(globex, "Slack", "xoxb-globex").await?;
    let blocks = [PostBlock::Markdown("Checkout is down".to_string())];
    let posted = world
        .posts()
        .post(
            globex,
            &BotPost {
                channel_names: &["#alerts".to_string(), "team-1500".to_string()],
                ..BotPost::new(WorkspaceType::Slack, &blocks)
            },
        )
        .await;
    assert_eq!(posted.threads.len(), 2, "{posted:?}");
    assert_eq!(world.pages_listed(), 3);
    assert_eq!(world.posted_in(), ["C_ALERTS", "C1500"]);
    Ok(())
}

#[tokio::test]
async fn a_channel_that_was_deleted_is_looked_for_again_once() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let project = world.project("Acme").await?;
    world.connect(project, "Slack", "xoxb-acme").await?;
    world.rule(project, "Slack", "ops").await?;
    let engine = world.engine();
    let incident = world.incident(project).await?;
    engine.post_message(&created(&incident)).await;
    assert_eq!(
        (world.pages_listed(), world.posted_in()),
        (1, vec!["C_OPS".to_string()])
    );

    // Renamed, it is the same channel: Slack finds it by its id.
    world.slack_has([channel("C_OPS", "ops-old")]);
    engine.post_message(&note(&incident)).await;
    assert_eq!(
        (world.pages_listed(), world.posted_in()),
        (0, vec!["C_OPS".to_string()])
    );

    // Deleted, and made again: found once, and kept.
    world.workspaces.lock().deleted.push("C_OPS".to_string());
    world.slack_has([channel("C_OPS_2", "ops")]);
    engine.post_message(&note(&incident)).await;
    engine.post_message(&note(&incident)).await;
    assert_eq!(world.pages_listed(), 1);
    assert_eq!(world.posted_in(), ["C_OPS_2", "C_OPS_2"]);
    assert_eq!(
        world.kept(project, "ops").await?.as_deref(),
        Some("C_OPS_2")
    );

    // Deleted for good: looked for once, then remembered as missing for MISSING_CHANNEL_TTL so
    // follow-up messages do not rescan conversations.list (#21685), while still logging not found.
    world.workspaces.lock().deleted.push("C_OPS_2".to_string());
    world.slack_has([]);
    engine.post_message(&note(&incident)).await;
    assert_eq!((world.pages_listed(), world.posted_in()), (1, vec![]));
    assert_eq!(world.kept(project, "ops").await?, None);
    engine.post_message(&note(&incident)).await;
    assert_eq!((world.pages_listed(), world.posted_in()), (0, vec![]));
    let not_sent = |why: &str| ("Error".to_string(), why.to_string());
    assert_eq!(
        world.log(project).await?,
        [
            sent_to("C_OPS"),
            sent_to("C_OPS"),
            sent_to("C_OPS_2"),
            sent_to("C_OPS_2"),
            not_sent("The Slack channel was not found. If it is private, invite OneUptime's bot to it in Slack. If it was deleted, pick another channel. Slack said: channel_not_found."),
            not_sent("The Slack channel #ops was not found. If it is a private channel, invite OneUptime's bot to it in Slack."),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_message_slack_asks_to_send_later_is_sent_later() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let project = world.project("Acme").await?;
    world.connect(project, "Slack", "xoxb-acme").await?;
    world.rule(project, "Slack", "ops").await?;
    let incident = world.incident(project).await?;
    for (path, times) in [("/api/conversations.list", 3), ("/api/chat.postMessage", 2)] {
        world.workspaces.lock().too_many.insert(path, times);
    }
    let since = Instant::now();
    let posted = world.engine().post_message(&created(&incident)).await;
    assert_eq!(posted.len(), 1, "{posted:?}");
    // Five times a second later, as Slack asks.
    let waited = since.elapsed();
    assert!(waited >= Duration::from_secs(5), "{waited:?}");
    assert_eq!((world.pages_listed(), world.posted_in().len()), (4, 3));
    assert_eq!(world.log(project).await?, [sent_to("C_OPS")]);
    Ok(())
}

#[tokio::test]
async fn missing_channel_is_negatively_cached_coalesced_and_invalidated() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let project = world.project("Acme").await?;
    world.connect(project, "Slack", "xoxb-acme").await?;
    world.rule(project, "Slack", "deleted-channel").await?;
    let others = (0..2_400).map(|n| (format!("C{n:04}"), format!("team-{n}")));
    world.slack_has(others);
    world.workspaces.lock().list_delay = Duration::from_millis(25);

    let incident = world.incident(project).await?;
    // 10 concurrent messages targeting the missing channel coalesce into one 3-page scan (#21685).
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..10 {
        let engine = world.engine();
        let message = note(&incident);
        set.spawn(async move {
            engine.post_message(&message).await;
        });
    }
    while let Some(res) = set.join_next().await {
        res?;
    }
    assert_eq!(world.pages_listed(), 3);
    assert!(world.posted_in().is_empty());

    // 10 subsequent messages hit the 10-minute negative cache: zero conversations.list calls.
    world.workspaces.lock().list_delay = Duration::ZERO;
    let engine = world.engine();
    for _ in 0..10 {
        engine.post_message(&note(&incident)).await;
    }
    assert_eq!(world.pages_listed(), 0);

    // Clearing the negative cache (e.g. on rule save or channel list refresh) lets a newly created
    // channel be discovered right away.
    world.slack_has([channel("C_NEW_DELETED", "deleted-channel")]);
    ou_notifications::slack::clear_missing_slack_channels(&world.pool, project).await;
    engine.post_message(&note(&incident)).await;
    assert_eq!(world.pages_listed(), 1);
    assert_eq!(world.posted_in(), ["C_NEW_DELETED"]);

    // An expired negative cache entry (older than 10 minutes) is ignored and rescans.
    sqlx::query(
        r#"UPDATE "WorkspaceProjectAuthToken"
           SET "miscData" = "miscData"
               #- ARRAY['channelCache', 'deleted-channel']
               || jsonb_build_object(
                    'missingChannelCache',
                    jsonb_build_object('deleted-channel', '2020-01-01T00:00:00.000Z')
                  )
           WHERE "projectId" = $1 AND "workspaceType" = 'Slack'"#,
    )
    .bind(project)
    .execute(&world.pool)
    .await?;
    engine.post_message(&note(&incident)).await;
    assert_eq!(world.pages_listed(), 1);
    assert_eq!(world.posted_in(), ["C_NEW_DELETED"]);
    Ok(())
}

#[tokio::test]
async fn long_retry_after_posts_known_channels_immediately_and_defers_remaining() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let project = world.project("Acme").await?;
    world.connect(project, "Slack", "xoxb-acme").await?;
    // Seed #ops in channelCache so it is already known while #new-room is uncached.
    sqlx::query(
        r#"UPDATE "WorkspaceProjectAuthToken"
           SET "miscData" = "miscData" || '{"channelCache": {"ops": {"id": "C_OPS", "name": "ops"}}}'::jsonb
           WHERE "projectId" = $1 AND "workspaceType" = 'Slack'"#,
    )
    .bind(project)
    .execute(&world.pool)
    .await?;
    world.rule(project, "Slack", "ops,new-room").await?;
    world.slack_has([channel("C_OPS", "ops"), channel("C_NEW_ROOM", "new-room")]);
    world.workspaces.lock().retry_after_secs = Some(45);
    world
        .workspaces
        .lock()
        .too_many
        .insert("/api/conversations.list", 1);

    let incident = world.incident(project).await?;
    let started = Instant::now();
    let engine = world.engine();
    engine.post_message(&note(&incident)).await;
    let elapsed = started.elapsed();

    // Must not sleep for 45s inside the worker slot, and #ops must post immediately (#21685).
    assert!(
        elapsed < Duration::from_secs(5),
        "expected fast return on 45s Retry-After, took {elapsed:?}"
    );
    assert_eq!(world.posted_in(), ["C_OPS"]);

    // Wait briefly for the async `leave_to_job` enqueue task to insert the delayed job.
    let mut delayed_job: Option<(String, f64, serde_json::Value)> = None;
    for _ in 0..40 {
        delayed_job = sqlx::query_as(
            r#"SELECT "idempotency_key",
                      EXTRACT(EPOCH FROM ("available_at" - NOW()))::float8,
                      "payload"
               FROM "ou_jobs"
               WHERE "queue" = 'RecordCreatedFollowUp'
                 AND "idempotency_key" LIKE 'workspace-posts-retry:%'
               LIMIT 1"#,
        )
        .fetch_optional(&world.pool)
        .await?;
        if delayed_job.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (line, delay_secs, payload) =
        delayed_job.ok_or("expected delayed WorkspacePostsOwed job")?;
    assert!(
        delay_secs >= 35.0,
        "expected delayed Retry-After job >= 35s out, got {delay_secs}s"
    );
    assert_eq!(
        payload["held"][0]["retryAfter"]["skipChannelIds"],
        serde_json::json!([["Slack", "C_OPS"]])
    );

    // Once the retry window elapses and the delayed job runs, #new-room posts without duplicating #ops.
    engine
        .post_waiting(WaitingPosts::Owed(&line), false)
        .await?;
    assert_eq!(world.posted_in(), ["C_NEW_ROOM"]);
    Ok(())
}
