//! How a feed entry's sentence reads after the name of whoever did it (Node's
//! `Utils/Markdown/FeedLead.ts`): an entry written for somebody's action follows their name -
//! "👤 Added **Deane Looi** as **Responder**" reads "👤 Valeria added **Deane Looi** as
//! **Responder**" in a channel, the emoji first and the verb in lower case.

/// The past-tense verbs an entry written for somebody's action opens with
/// (`FEED_LEAD_VERBS`), in order.
const FEED_LEAD_VERBS: [&str; 60] = [
    "acknowledged",
    "added",
    "applied",
    "approved",
    "archived",
    "assigned",
    "attached",
    "cancelled",
    "changed",
    "closed",
    "completed",
    "connected",
    "created",
    "declared",
    "deleted",
    "disabled",
    "disconnected",
    "dismissed",
    "enabled",
    "ended",
    "escalated",
    "executed",
    "handed",
    "invited",
    "joined",
    "left",
    "linked",
    "marked",
    "merged",
    "moved",
    "muted",
    "notified",
    "paged",
    "posted",
    "ran",
    "reassigned",
    "rejected",
    "removed",
    "renamed",
    "reopened",
    "requested",
    "reset",
    "resolved",
    "restored",
    "resumed",
    "scheduled",
    "sent",
    "set",
    "shared",
    "skipped",
    "snoozed",
    "started",
    "stopped",
    "took",
    "triggered",
    "unassigned",
    "unlinked",
    "unmuted",
    "updated",
    "uploaded",
];

/// Whether `c` is part of the emoji a line opens with: a pictograph, its modifiers, joiners
/// and variation selectors.
fn is_part_of_an_emoji(c: char) -> bool {
    matches!(
        c,
        '\u{200D}'
            | '\u{FE0F}'
            | '\u{00A9}'
            | '\u{00AE}'
            | '\u{203C}'
            | '\u{2049}'
            | '\u{2122}'
            | '\u{2139}'
            | '\u{2194}'..='\u{21AA}'
            | '\u{231A}'..='\u{23FF}'
            | '\u{24C2}'
            | '\u{25AA}'..='\u{25FE}'
            | '\u{2600}'..='\u{27BF}'
            | '\u{2934}'
            | '\u{2935}'
            | '\u{2B05}'..='\u{2B55}'
            | '\u{3030}'
            | '\u{303D}'
            | '\u{3297}'
            | '\u{3299}'
            | '\u{1F000}'..='\u{1FAFF}'
    )
}

/// `sentence` as it reads after somebody's name, or `None` when it is not one written to follow
/// a name (`getSentenceAfterName`): one that opens in lower case already is; one that opens with
/// an action's verb reads with the verb in lower case.
fn sentence_after_name(sentence: &str) -> Option<String> {
    let first = sentence.chars().next()?;
    if first.is_lowercase() {
        return Some(sentence.to_owned());
    }
    let length = sentence.bytes().take_while(u8::is_ascii_alphabetic).count();
    let (word, rest) = sentence.split_at(length);
    let verb = word.to_ascii_lowercase();
    let ends_there = rest.is_empty() || rest.starts_with([' ', '\t']);
    (ends_there && FEED_LEAD_VERBS.contains(&verb.as_str())).then(|| format!("{verb}{rest}"))
}

/// A channel's line, opened by whoever did what it says (`leadWithAuthorMarkdown`): its emoji,
/// then `author` (Markdown), then the sentence with its verb in lower case. A line that is no
/// sentence written to follow a name has the name in front of it, and one by nobody is as it
/// was.
pub fn lead_with_author(author: &str, markdown: &str) -> String {
    let author = author.trim();
    if author.is_empty() {
        return markdown.to_owned();
    }
    let text = markdown.trim_start();
    let after_emoji = text.trim_start_matches(is_part_of_an_emoji);
    let emoji = &text[..text.len() - after_emoji.len()];
    match sentence_after_name(after_emoji.trim_start_matches([' ', '\t'])) {
        None => format!("{author} {markdown}"),
        Some(sentence) if emoji.is_empty() => format!("{author} {sentence}"),
        Some(sentence) => format!("{emoji} {author} {sentence}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_reads_on_from_the_name_of_whoever_did_it() {
        for (line, read) in [
            (
                "👤 Added **Deane** as **Responder**",
                "👤 @ana added **Deane** as **Responder**",
            ),
            ("✏️ Changed an override", "✏️ @ana changed an override"),
            ("👨🏻‍💻  Uploaded a file", "👨🏻‍💻 @ana uploaded a file"),
            ("posted **private note**", "@ana posted **private note**"),
            ("  Resolved", "@ana resolved"),
            // Not written to follow a name: it stays as it is, after the name.
            (
                "**Incident 7 was updated.**",
                "@ana **Incident 7 was updated.**",
            ),
            ("🔔 Setup is done", "@ana 🔔 Setup is done"),
            ("🔔", "@ana 🔔"),
        ] {
            assert_eq!(lead_with_author("@ana ", line), read);
        }
        assert_eq!(lead_with_author(" ", "👤 Added Bob"), "👤 Added Bob");
    }
}
