//! What somebody typed, as Slack sends it: people, groups, channels, links and dates as tokens
//! (`<@U0123|nawaz>`), and "&", "<" and ">" escaped (Node's `SlackCommandParser`).

use crate::chat_pages::{MentionedGroup, MentionedPerson, PageToken};

/// The next token at or after `from`: where it starts, what is in it, and where it ends.
pub(super) fn next_token(text: &str, mut from: usize) -> Option<(usize, &str, usize)> {
    loop {
        let start = from + text[from..].find('<')?;
        let inside = start + 1;
        let end = inside + text[inside..].find(['<', '>', '\n'])?;
        if text[end..].starts_with('>') {
            return Some((start, &text[inside..end], end + 1));
        }
        from = end;
    }
}

/// A token's target and its label: "@U0123" and "nawaz".
pub(super) fn target_and_label(inside: &str) -> (&str, &str) {
    inside.split_once('|').unwrap_or((inside, ""))
}

fn without_at(label: &str) -> &str {
    label.strip_prefix('@').unwrap_or(label)
}

/// A person or a group; none for a channel, a link or a date.
fn mention_of(inside: &str) -> Option<PageToken> {
    let (target, label) = target_and_label(inside);
    let name = without_at(label);
    if let Some(id) = target.strip_prefix('@').filter(|id| !id.is_empty()) {
        return Some(PageToken::Person(MentionedPerson {
            id: id.to_owned(),
            name: name.to_owned(),
        }));
    }
    if let Some(id) = target.strip_prefix("!subteam^") {
        return Some(PageToken::Group(MentionedGroup {
            name: if name.is_empty() { id } else { name }.to_owned(),
            id: id.to_owned(),
        }));
    }
    matches!(target, "!here" | "!channel" | "!everyone").then(|| {
        PageToken::Group(MentionedGroup {
            name: target.trim_start_matches('!').to_owned(),
            id: String::new(),
        })
    })
}

/// A token as people read it: "@nawaz", "#ops", a link's label, a date's fallback.
fn text_of_token(inside: &str) -> String {
    let (target, label) = target_and_label(inside);
    if target.starts_with("!date") {
        return label.to_owned();
    }
    if let Some(special) = target.strip_prefix('!') {
        let name = if label.is_empty() {
            special.split('^').next().unwrap_or(special)
        } else {
            without_at(label)
        };
        return format!("@{name}");
    }
    match target.chars().next() {
        Some(mark @ ('@' | '#')) if !label.is_empty() => {
            format!("{mark}{}", label.strip_prefix(mark).unwrap_or(label))
        }
        _ if label.is_empty() => target.to_owned(),
        _ => label.to_owned(),
    }
}

/// The text as it was typed.
pub(crate) fn plain_text(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut from = 0;
    while let Some((start, inside, end)) = next_token(text, from) {
        plain.push_str(&text[from..start]);
        plain.push_str(&text_of_token(inside));
        from = end;
    }
    plain.push_str(&text[from..]);
    unescaped(&plain)
}

/// The three characters that Slack escapes, as they were typed: "&amp;lt;" is "&lt;".
pub(super) fn unescaped(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// What follows a command's first word: the people and groups Slack names by their ids, and the
/// text around them as it was typed.
pub(crate) fn page_tokens(text: &str) -> Vec<PageToken> {
    let text = text.trim_start();
    let text = text
        .find(char::is_whitespace)
        .map_or("", |word_end| &text[word_end..]);
    let mut tokens = Vec::new();
    let add_text = |tokens: &mut Vec<PageToken>, text: &str| {
        let text = plain_text(text);
        if !text.is_empty() {
            tokens.push(PageToken::Text(text));
        }
    };
    let (mut text_start, mut from) = (0, 0);
    while let Some((start, inside, end)) = next_token(text, from) {
        from = end;
        if let Some(mention) = mention_of(inside) {
            add_text(&mut tokens, &text[text_start..start]);
            tokens.push(mention);
            text_start = end;
        }
    }
    add_text(&mut tokens, &text[text_start..]);
    tokens
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat_pages::PageText;

    fn person(id: &str, name: &str) -> MentionedPerson {
        MentionedPerson {
            id: id.to_owned(),
            name: name.to_owned(),
        }
    }

    fn group(id: &str, name: &str) -> MentionedGroup {
        MentionedGroup {
            name: name.to_owned(),
            id: id.to_owned(),
        }
    }

    fn read(text: &str) -> PageText {
        PageText::read(&page_tokens(text))
    }

    #[test]
    fn a_command_names_people_and_groups_by_their_ids() {
        assert_eq!(
            page_tokens("page <@U0NAWAZ|nawaz> The checkout API is down"),
            [
                PageToken::Text(" ".to_owned()),
                PageToken::Person(person("U0NAWAZ", "nawaz")),
                PageToken::Text(" The checkout API is down".to_owned()),
            ]
        );
        assert_eq!(
            read("PAGE: <@U0NAWAZ>, <@U0SIMON|@simon>: replica is behind"),
            PageText {
                people: vec![person("U0NAWAZ", ""), person("U0SIMON", "simon")],
                message: "replica is behind".to_owned(),
                ..PageText::default()
            }
        );
        assert_eq!(
            read("  page <!subteam^S0DB|@oncall-db> <!subteam^S1> <!here> <!channel|channel> db"),
            PageText {
                groups: vec![
                    group("S0DB", "oncall-db"),
                    group("S1", "S1"),
                    group("", "here"),
                    group("", "channel"),
                ],
                message: "db".to_owned(),
                ..PageText::default()
            }
        );
        // An app made from an older manifest sends the name alone.
        assert_eq!(
            read("page @nawaz db down"),
            PageText {
                unknown_names: vec!["@nawaz".to_owned()],
                message: "db down".to_owned(),
                ..PageText::default()
            }
        );
        assert_eq!(page_tokens("page"), []);
        assert_eq!(page_tokens(""), []);
    }

    #[test]
    fn a_message_reads_as_it_was_typed() {
        assert_eq!(
            read(
                "page <@U0NAWAZ|nawaz> see <#C0OPS|ops> and <https://status.example.com|the status \
                 page> since <!date^1760290080^{time}|17:28 UTC>, ask <@U0SIMON|simon> too: p99 \
                 &gt; 2s &amp; errors &lt; 1% &amp;lt;"
            )
            .message,
            "see #ops and the status page since 17:28 UTC, ask @simon too: p99 > 2s & errors < 1% \
             &lt;"
        );
        assert_eq!(
            read("page <@U0NAWAZ db down").message,
            "<@U0NAWAZ db down",
            "a token that never closes"
        );
        assert_eq!(
            plain_text("<!subteam^S0> <!everyone> <#C0OPS> <https://example.com> <<@U1|ada>"),
            "@subteam @everyone #C0OPS https://example.com <@ada"
        );
    }
}
