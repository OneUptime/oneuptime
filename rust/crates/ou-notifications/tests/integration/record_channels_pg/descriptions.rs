//! How much of a record's description its channels read (#14506): all of it, its first lines or
//! none of it, as their rules ask, in every workspace and with the same buttons below it. What a
//! channel was told stays in its card as the record moves on.

use super::*;
use ou_db_pg::workspace_messaging::LessDescription;

/// `message` about an incident that is down since ten, with that as its description.
fn describing(mut message: WorkspaceMessage) -> WorkspaceMessage {
    let title = message.markdown.clone();
    message.markdown = format!("{title}:\n\nSince 10:00, in eu and us.");
    message.less_description = Some(LessDescription {
        first_lines: format!("{title}:\n\nSince 10:00…"),
        none: title,
    });
    message
}

/// How much of the description a workspace was sent.
fn description_in(sent: &Value) -> &'static str {
    let sent = sent.to_string();
    assert!(sent.contains("Checkout is down"), "{sent}");
    if sent.contains("Since 10:00, in eu and us.") {
        "all"
    } else if sent.contains("Since 10:00…") {
        "first lines"
    } else {
        assert!(!sent.contains("Since"), "{sent}");
        "none"
    }
}

#[tokio::test]
async fn every_workspace_says_as_much_of_a_description_as_its_rule_asks_for() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let all_buttons = [
        "👀 Acknowledge Incident",
        "✅ Resolve Incident",
        "📄 Add Note",
        "🔗 View Incident",
    ];
    let link = &all_buttons[3..];
    let workspaces = [
        ("Slack", "/api/chat.postMessage", &all_buttons[..]),
        (
            "MicrosoftTeams",
            "POST /v3/conversations/",
            &all_buttons[..],
        ),
        ("Mattermost", "POST /api/v4/posts", link),
        ("Matrix", "/send/m.room.message/", link),
    ];
    for (workspace, ..) in workspaces {
        world.connect(workspace).await?;
        world
            .rule(workspace, json!({ "shouldCreateNewChannel": true }))
            .await?;
    }
    for (choice, read) in [
        (Value::Null, "all"),
        (json!("Full"), "all"),
        (json!("FirstLines"), "first lines"),
        (json!("None"), "none"),
    ] {
        world
            .execute(format!(
                r#"UPDATE "WorkspaceNotificationRule" SET "notificationRule" =
                   "notificationRule" || '{{"descriptionToPost": {choice}}}'::jsonb"#
            ))
            .await?;
        let incident = world.incident("Checkout is down").await?;
        assert_eq!(world.open(&incident).await.len(), workspaces.len());
        world.forget_calls();
        let message = describing(created(&incident, "**Checkout is down**"));
        world.engine.post_message(&message).await;
        for (workspace, path, buttons) in workspaces {
            let sent = world.sent(path);
            assert_eq!(sent.len(), 1, "{workspace}: {sent:?}");
            assert_eq!(description_in(&sent[0]), read, "{workspace}: {}", sent[0]);
            let sent = sent[0].to_string();
            for button in buttons {
                assert!(sent.contains(button), "{workspace}: no {button} in {sent}");
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_channel_keeps_reading_as_much_as_its_rules_ask_for() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    world.connect("Slack").await?;
    let posts_in = |channels: &str, description: &str| {
        json!({
            "shouldPostToExistingChannel": true, "existingChannelNames": channels,
            "descriptionToPost": description,
        })
    };
    // Two rules post in #exec: the one that asks for more is heard.
    for rule in [
        json!({ "shouldCreateNewChannel": true }),
        posts_in("ops, exec", "None"),
        posts_in("exec", "FirstLines"),
    ] {
        world.rule("Slack", rule).await?;
    }
    let incident = world.incident("Checkout is down").await?;
    sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "idempotency_key")
           VALUES ($1, '{"jobName": "RecordCreatedFollowUp"}', 'running', $2)"#,
    )
    .bind(RECORD_FOLLOW_UP_QUEUE)
    .bind(record_created_follow_up_key(&incident).ok_or("no key")?)
    .execute(&world.pool)
    .await?;

    // Its description is edited while the incident is being created: that line waits for the card.
    let edit = "✏️ **Checkout is down** has a new description";
    let mut edit = describing(WorkspaceMessage::new(incident.clone(), edit));
    edit.update_kinds = Some(vec![WorkspaceUpdateKind::Edits]);
    assert!(world.engine.post_message(&edit).await.is_empty());

    let own = world.open(&incident).await;
    let own = own.first().ok_or("no channel")?.0.as_str();
    let card = describing(created(&incident, "**Checkout is down**"));
    world.engine.post_message(&card).await;
    world.engine.post_held_messages(&incident).await?;
    let read = |sent: &[Value]| -> Vec<(String, &'static str)> {
        let channel = |sent: &Value| sent["channel"].as_str().unwrap_or_default().to_string();
        sent.iter()
            .map(|sent| (channel(sent), description_in(sent)))
            .collect()
    };
    let each_channel = [(own, "all"), ("C_OPS", "none"), ("C_EXEC", "first lines")]
        .map(|(channel, read)| (channel.to_string(), read));
    let posts = world.sent("/api/chat.postMessage");
    assert_eq!(
        read(&posts),
        [each_channel.clone(), each_channel.clone()].concat()
    );

    // Acknowledged, each card says so below what it said.
    world.move_to(&incident, "Acknowledged").await?;
    world.engine.refresh_announcement_card(&incident).await;
    let mut edits = Vec::new();
    for _ in 0..200 {
        edits = world.sent("/api/chat.update");
        if edits.len() >= each_channel.len() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(read(&edits), each_channel);
    for edit in &edits {
        assert!(
            words(edit).contains("Current State: *Acknowledged*"),
            "{edit}"
        );
    }
    Ok(())
}
