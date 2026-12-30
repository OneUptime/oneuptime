//! Links in the words of links without end, in a message to Slack: written on a server's thread,
//! and shown with their words, not a step of the thread's stack for every link.

use std::collections::HashMap;

use ou_notifications::slack::{
    build_slack_blocks, markdown_to_slack_mrkdwn, markdown_to_webhook_text, SlackBlockInput,
};
use ou_testkit::on_a_server_thread;
use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// As many links in each other as one message to Slack has room for.
const DEEP: usize = 6_500;

/// `words` in `count` links, one in the words of the other.
fn in_links(count: usize, words: &str) -> String {
    format!("{}{words}{}", "[".repeat(count), "](x)".repeat(count))
}

#[test]
fn links_in_links_without_end_reach_a_channel_with_the_text_before_them() -> TestResult {
    let text = format!("**Read this**\n{}", in_links(DEEP, "checkout"));
    let blocks = on_a_server_thread(move || {
        build_slack_blocks(&[SlackBlockInput::Markdown(text)], &HashMap::new(), false).blocks
    })?;
    let sent = Value::from(blocks).to_string();
    assert!(sent.contains("*Read this*"), "{} characters", sent.len());
    assert!(sent.contains("checkout"), "{} characters", sent.len());
    Ok(())
}

#[test]
fn links_in_links_without_end_reach_a_webhook_with_the_text_after_them() -> TestResult {
    let text = format!("{}\n**Read on**", in_links(DEEP, "checkout"));
    let sent = on_a_server_thread(move || markdown_to_webhook_text(&text))?;
    assert!(sent.contains("checkout"), "{} characters", sent.len());
    assert!(sent.ends_with("\n*Read on*"), "{} characters", sent.len());
    Ok(())
}

#[test]
fn links_in_links_show_their_words_and_what_is_far_in_stays_as_typed() {
    for (count, shown) in [(10, "<x|checkout>"), (33, "<x|[checkout](x)>")] {
        assert_eq!(
            markdown_to_slack_mrkdwn(&in_links(count, "checkout")),
            shown
        );
    }
}
