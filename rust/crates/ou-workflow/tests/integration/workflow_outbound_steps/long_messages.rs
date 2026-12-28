//! A message longer than its chat tool takes, as the tool's webhook gets it: cut to fit, and
//! ending with where the rest is.

use super::*;
use ou_markdown::{
    utf16_len, MicrosoftTeamsMessageSize, MICROSOFT_TEAMS_INCOMING_WEBHOOK_BUDGET_IN_BYTES,
    SLACK_SECTION_TEXT_MAX_LENGTH, SLACK_TRUNCATED_SECTION_NOTE, TRUNCATED_TEXT_NOTE,
};

/// What a chat tool's webhook gets of a step whose Message Text is `text`.
async fn sent(component_id: &str, text: &str) -> Result<Value, Box<dyn std::error::Error>> {
    let (url, tool) = Webhook::answering(&[]).await?;
    let args = json!({ "webhook-url": url, "text": text });
    let run = run_step_on(on_this_machine(), None, component_id, args).await?;
    assert_eq!(run.workflow_status, WorkflowStatus::Success, "{}", run.logs);
    let mut taken = std::mem::take(&mut tool.lock().taken);
    assert_eq!(taken.len(), 1);
    Ok(taken.remove(0))
}

/// The texts of the sections a message to Slack goes as.
async fn slack_sections(text: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let message = sent(SLACK_STEP, text).await?;
    let blocks = message["blocks"].as_array().ok_or("no blocks")?;
    let sections = blocks.iter().map(|block| {
        let text = block["text"]["text"].as_str().unwrap_or_default();
        let section = json!({ "type": "section", "text": { "type": "mrkdwn", "text": text } });
        assert_eq!(*block, section);
        text.to_owned()
    });
    Ok(sections.collect())
}

// #18660
#[tokio::test]
async fn a_long_slack_message_goes_as_sections_that_cut_no_link_apart() -> TestResult {
    let short = "*Deploy* finished: <https://example.com/deploys/42|what is new>";
    assert_eq!(slack_sections(short).await?, [short]);

    let said = "*two services* wait on <https://example.com/incidents/42|the incident of today>, ";
    let fits_in_three = said.repeat(80);
    let sections = slack_sections(&fits_in_three).await?;
    assert_eq!(sections.len(), 3);
    assert_eq!(sections.concat(), fits_in_three.trim_end());

    let too_long = said.repeat(900);
    let cut = slack_sections(&too_long).await?;
    assert_eq!(cut.len(), 10);
    let shown = cut.concat();
    let shown = shown
        .strip_suffix(SLACK_TRUNCATED_SECTION_NOTE)
        .ok_or("nothing says that it was cut")?;
    assert!(too_long.starts_with(shown));

    for section in sections.iter().chain(&cut) {
        assert!(utf16_len(section) <= SLACK_SECTION_TEXT_MAX_LENGTH);
        assert_eq!(section.matches('*').count() % 2, 0, "{section}");
        assert_eq!(
            section.matches('<').count(),
            section.matches('>').count(),
            "{section}"
        );
    }
    Ok(())
}

/// The block a message to Slack shows a picture of this name with.
type PictureBlock<'a> = &'a dyn Fn(&str) -> Value;

// #19372: Slack takes 50 blocks in one message, and each picture is one, as is the text before it.
#[tokio::test]
async fn a_message_with_many_pictures_arrives_whole_in_a_connected_slack_channel() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let png = STANDARD.encode(b"\x89PNG\r\n\x1a\na screenshot");
    let text: String = (1..=30)
        .map(|n| format!("Step {n}\n\n![Shot {n}](data:image/png;base64,{png})\n\n"))
        .collect();
    let shown = |name: &str| {
        json!({
            "type": "image",
            "slack_file": { "id": "F0LOGIN001" },
            "alt_text": name,
            "title": { "type": "plain_text", "text": name },
        })
    };
    let named =
        |name: &str| json!({ "type": "section", "text": { "type": "plain_text", "text": name } });
    let pictures: [(bool, PictureBlock<'_>); 2] = [(false, &shown), (true, &named)];
    for (shows_no_pictures, picture) in pictures {
        let slack: SharedSlack = Arc::new(Mutex::new(FakeSlack {
            channels: vec![("C0DEPLOYS1", "deployments", "T1", false)],
            shows_no_pictures,
            ..FakeSlack::default()
        }));
        let (project, backend) = connected_to(&slack, &pool, &json!({})).await?;
        let args = json!({ "channel-name": "#deployments", "text": text });
        let args = args.as_object().cloned().unwrap_or_default();
        let posted = backend
            .execute_integration(SLACK_STEP, &project, &args)
            .await?;
        assert_eq!(posted["ts"], "1700000001.0001");

        let slack = slack.lock();
        let messages = slack.posted.iter().map(|post| post["blocks"].as_array());
        let messages: Vec<&Vec<Value>> = messages.flatten().collect();
        let sizes: Vec<usize> = messages.iter().map(|blocks| blocks.len()).collect();
        assert_eq!(sizes, [50, 10]);
        let expected: Vec<Value> = (1..=30)
            .flat_map(|n| {
                let step = json!({ "type": "mrkdwn", "text": format!("Step {n}") });
                let step = json!({ "type": "section", "text": step });
                [step, picture(&format!("Shot {n}"))]
            })
            .collect();
        assert_eq!(
            messages.into_iter().flatten().collect::<Vec<_>>(),
            expected.iter().collect::<Vec<_>>()
        );
    }
    Ok(())
}

// #18660
#[tokio::test]
async fn a_long_teams_message_is_cut_to_what_a_webhook_takes_as_it_is_sent() -> TestResult {
    let step = "microsoft-teams-send-message-to-channel";
    let text_of = |message: &Value| {
        let text = message.pointer("/attachments/0/content/body/0/text");
        text.and_then(Value::as_str).map(str::to_owned)
    };
    let short = "Deploy finished";
    let message = sent(step, short).await?;
    assert_eq!(text_of(&message).as_deref(), Some(short));

    // Letters of one byte, of three, and some that JSON writes as two.
    for word in ["deploy ", "配置", "\"a\"\n"] {
        let text = word.repeat(100_000 / word.len());
        let message = sent(step, &text).await?;
        let size = MicrosoftTeamsMessageSize::get_incoming_webhook_json_size_in_bytes(&message);
        let budget = MICROSOFT_TEAMS_INCOMING_WEBHOOK_BUDGET_IN_BYTES;
        assert!((budget / 2..=budget).contains(&size), "{word}: {size}");
        let sent = text_of(&message).ok_or("no text")?;
        let shown = sent
            .strip_suffix(&format!("\n\n_{TRUNCATED_TEXT_NOTE}_"))
            .ok_or("nothing says that it was cut")?;
        assert!(text.starts_with(shown), "{word}");
    }
    Ok(())
}

// #18660
#[tokio::test]
async fn a_long_discord_message_ends_with_where_the_rest_is() -> TestResult {
    let step = "discord-send-message-to-channel";
    let fits = "x".repeat(2_000);
    let message = json!({ "content": fits });
    assert_eq!(sent(step, &fits).await?, message);

    let message = sent(step, &format!("{fits}x")).await?;
    let content = message["content"].as_str().ok_or("no content")?;
    assert_eq!(utf16_len(content), 2_000);
    let shown = content.strip_suffix(TRUNCATED_TEXT_NOTE);
    assert!(shown.is_some_and(|shown| fits.starts_with(shown)));
    Ok(())
}
