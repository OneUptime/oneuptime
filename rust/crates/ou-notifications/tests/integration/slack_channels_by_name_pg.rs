//! A Slack channel a rule names is looked for once and kept, whatever else the workspace has;
//! one that is gone is looked for again; and a message Slack asks to send later is sent later
//! (#16931). On a fresh copy of the schema (`OU_TEST_PG_URL`; skipped without it).

use std::time::{Duration, Instant};

use ou_db_pg::workspace_messaging::{WorkspaceMessaging, WorkspaceType};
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

    // Deleted for good: looked for once by each message, and said not to be there.
    world.workspaces.lock().deleted.push("C_OPS_2".to_string());
    world.slack_has([]);
    engine.post_message(&note(&incident)).await;
    assert_eq!((world.pages_listed(), world.posted_in()), (1, vec![]));
    assert_eq!(world.kept(project, "ops").await?, None);
    engine.post_message(&note(&incident)).await;
    assert_eq!((world.pages_listed(), world.posted_in()), (1, vec![]));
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
