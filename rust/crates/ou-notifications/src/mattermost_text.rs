//! Markdown as Mattermost takes it in a post (Node's `MattermostUtil.getMessageText`): a name
//! or a description that holds "@channel" or "@alice" notifies nobody, and the text is held to
//! what a post takes.

use ou_db_pg::workspace_messaging::WorkspaceMention;
use ou_markdown::{fit_text_to_length, TRUNCATED_TEXT_NOTE, WORD_JOINER};

use crate::workspace_message_time;

/// The longest post Mattermost takes (`MattermostUtil.MESSAGE_MAX_LENGTH`).
const MESSAGE_MAX_LENGTH: usize = 16_383;

/// `markdown` as a post says it: its moments in UTC, every mention broken but those of
/// `mentions`, and cut with a note when it is longer than a post.
pub fn message_text(markdown: &str, mentions: &[WorkspaceMention]) -> String {
    let fit = |text: &str| fit_text_to_length(text, MESSAGE_MAX_LENGTH, TRUNCATED_TEXT_NOTE);
    let cut = fit(&workspace_message_time::to_plain_text(markdown));
    fit(&break_mentions(&cut, mentions))
}

/// `text` with every mention in it broken (`neutralizeMentions` with nobody to mention): what a
/// person typed into a record - a channel's topic, say - notifies nobody.
pub(crate) fn neutralize_mentions(text: &str) -> String {
    break_mentions(text, &[])
}

/// A character a web address cannot run past: white space, or what opens a link.
fn ends_word(byte: u8) -> bool {
    matches!(byte, b' ' | b'\n' | b'\r' | b'\t' | b'(' | b'<' | b'[')
}

/// `text` with an invisible joiner in every mention Mattermost could read
/// (`MattermostUtil.neutralizeMentions`): after an "@" that starts a word, before a letter or a
/// digit. An address ("alice@example.com") is no mention, nor is an "@" in a web address. A
/// mention of one of `kept`, whole, stays.
fn break_mentions(text: &str, kept: &[WorkspaceMention]) -> String {
    let bytes = text.as_bytes();
    let mut broken = String::with_capacity(text.len());
    let mut copied_up_to = 0;
    let mut is_in_address = false;
    for (index, byte) in bytes.iter().copied().enumerate() {
        if ends_word(byte) {
            is_in_address = false;
        } else if bytes[index..].starts_with(b"://") {
            is_in_address = true;
        }
        if byte != b'@' || is_in_address {
            continue;
        }
        let starts_word = index
            .checked_sub(1)
            .and_then(|before| bytes.get(before))
            .is_none_or(|before| !before.is_ascii_alphanumeric() && *before != b'_');
        let names_somebody = bytes.get(index + 1).is_some_and(u8::is_ascii_alphanumeric);
        if starts_word && names_somebody && !is_one_of(&text[index + 1..], kept) {
            broken.push_str(&text[copied_up_to..=index]);
            broken.push(WORD_JOINER);
            copied_up_to = index + 1;
        }
    }
    broken.push_str(&text[copied_up_to..]);
    broken
}

/// Whether `after`, what follows an "@", starts with the whole username of one of `mentions`
/// (`WorkspaceMentions.isMattermostMentionAt`). Mattermost reads a username on through letters,
/// digits, ".", "-" and "_"; a "." with none of them after it ends the sentence.
fn is_one_of(after: &str, mentions: &[WorkspaceMention]) -> bool {
    let reads_on = |byte: Option<&u8>| {
        byte.is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    };
    mentions.iter().any(|mention| {
        !mention.name.is_empty()
            && after
                .strip_prefix(mention.name.as_str())
                .is_some_and(|rest| {
                    let rest = rest.as_bytes();
                    !reads_on(rest.first()) || (rest[0] == b'.' && !reads_on(rest.get(1)))
                })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn says(markdown: &str, usernames: &[&str]) -> String {
        let mentions: Vec<WorkspaceMention> = usernames
            .iter()
            .map(|username| WorkspaceMention {
                text: format!("@{username}"),
                workspace_user_id: "abcdefghijklmnopqrstuvwxyz".to_owned(),
                name: (*username).to_owned(),
            })
            .collect();
        message_text(markdown, &mentions).replace(WORD_JOINER, "|")
    }

    #[test]
    fn a_post_notifies_only_whom_it_mentions_on_purpose() {
        assert_eq!(
            says("@channel: @ana.lee is on call, then @bob", &["ana.lee"]),
            "@|channel: @ana.lee is on call, then @|bob"
        );
        // A longer name is somebody else's; a sentence's end is none of it.
        assert_eq!(
            says("@ana.leech and @ana.lee.", &["ana.lee"]),
            "@|ana.leech and @ana.lee."
        );
        assert_eq!(
            says("[@all](https://x.test)", &[]),
            "[@|all](https://x.test)"
        );
    }

    #[test]
    fn an_address_keeps_its_characters() {
        for text in [
            "alice@example.com",
            "https://example.com/@alice",
            "é @ é@é",
            "",
        ] {
            assert_eq!(says(text, &[]), text);
        }
    }

    #[test]
    fn a_post_is_held_to_what_mattermost_takes_with_its_moments_in_utc() {
        // Mattermost counts characters, as Node's `length` does, not bytes: the note's "…"
        // and "—" are one each.
        let long = message_text(&"a".repeat(20_000), &[]);
        let length = long.encode_utf16().count();
        assert_eq!(length, MESSAGE_MAX_LENGTH, "{length}");
        assert!(long.ends_with(TRUNCATED_TEXT_NOTE.trim_end()), "{long}");
        assert_eq!(
            says("until {{TIME(2026-12-18T16:50:07Z)}}", &[]),
            "until 16:50 UTC"
        );
    }
}
