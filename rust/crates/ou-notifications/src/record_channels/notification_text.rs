//! What a notification on a phone or a desktop shows of a message (Node's
//! `WorkspaceNotificationText`): its first paragraph, or its title, as plain text with its moments
//! in UTC - with the next one after it when it only introduces it, as "Incident INC-42 Created:"
//! does.

use ou_markdown::{cut_to_length, first_paragraphs, utf16_len};

use crate::workspace_bot_posts::PostBlock;
use crate::workspace_message_time;

/// The longest text a notification shows (`MAX_LENGTH`).
const MAX_LENGTH: usize = 200;

/// How much of a message is read for it (`MAX_MARKDOWN_READ`).
const MAX_MARKDOWN_READ: usize = 4_000;

/// What a notification shows of a message; none when it says nothing in words.
pub(crate) fn notification_text(blocks: &[PostBlock]) -> Option<String> {
    blocks
        .iter()
        .filter_map(|block| match block {
            PostBlock::Header(text) | PostBlock::Markdown(text) => Some(notification_line(text)),
            PostBlock::Context(_)
            | PostBlock::Buttons(_)
            | PostBlock::Menu(_)
            | PostBlock::LinkButton { .. }
            | PostBlock::Divider => None,
        })
        .find(|line| !line.is_empty())
}

/// [`notification_text`] of a message that is all Markdown; empty when it says nothing in words.
pub fn notification_line(markdown: &str) -> String {
    let mut paragraphs =
        first_paragraphs(cut_to_length(markdown, MAX_MARKDOWN_READ), 2).into_iter();
    let mut line = paragraphs.next().unwrap_or_default();
    if line.ends_with(':') {
        if let Some(next) = paragraphs.next() {
            line = format!("{line} {next}");
        }
    }
    let line = workspace_message_time::to_plain_text(&line);
    cut(line.trim_end_matches([':', ' ']))
}

/// The text, or its start up to a word's end where that is not much shorter.
fn cut(text: &str) -> String {
    if utf16_len(text) <= MAX_LENGTH {
        return text.to_string();
    }
    let room = cut_to_length(text, MAX_LENGTH - 1);
    let kept = if text[room.len()..].starts_with(' ') {
        room
    } else {
        room.rfind(' ')
            .map(|space| &room[..space])
            .filter(|words| utf16_len(words) > (MAX_LENGTH - 1) / 2)
            .unwrap_or(room)
    };
    format!("{}…", kept.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(markdown: &str) -> Option<String> {
        notification_text(&[
            PostBlock::Divider,
            PostBlock::Markdown(markdown.to_string()),
        ])
    }

    #[test]
    fn a_notification_shows_the_first_paragraph_in_words() {
        assert_eq!(
            of("👀 Changed **[Incident INC-42](https://x) State** to **Acknowledged**\n\nmore")
                .as_deref(),
            Some("👀 Changed Incident INC-42 State to Acknowledged")
        );
        // A heading says what follows it.
        assert_eq!(
            of("#### 🚨 Incident INC-42 Created:\n\n**Checkout is down**:\n\nSince 10:00")
                .as_deref(),
            Some("🚨 Incident INC-42 Created: Checkout is down")
        );
        assert_eq!(of("```\npanic\n```"), None);
        assert_eq!(notification_text(&[]), None);
        assert_eq!(
            notification_text(&[PostBlock::Header("Summary".to_string())]).as_deref(),
            Some("Summary")
        );
        // Nothing draws a moment in a notification: it is in UTC.
        assert_eq!(
            of("📞 Ana is on call until {{DATE(2026-12-18T16:50:07Z, SHORT)}} at {{TIME(2026-12-18T16:50:07Z)}}.")
                .as_deref(),
            Some("📞 Ana is on call until 2026-12-18 at 16:50 UTC.")
        );
    }

    #[test]
    fn a_long_paragraph_is_cut_at_a_word() {
        let cut = of(&"word ".repeat(100)).unwrap_or_default();
        assert!(
            cut.ends_with("word…") && utf16_len(&cut) <= MAX_LENGTH,
            "{cut}"
        );
        let cut = of(&"x".repeat(300)).unwrap_or_default();
        assert_eq!(utf16_len(&cut), MAX_LENGTH);
    }
}
