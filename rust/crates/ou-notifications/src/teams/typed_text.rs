//! What somebody typed to the bot, as Microsoft Teams sends it: whom they mention as `<at>` tags,
//! which the message's own list of mentions tells apart, and a few characters as references
//! (Node's `MicrosoftTeamsPage.getPageTokens`).

use std::mem;

use serde_json::Value;

use crate::chat_pages::{MentionedGroup, MentionedPerson, PageToken};

const TAG: &str = "<at";
const TAG_END: &str = "</at>";

/// What the ids of people start with. Those of tags, channels and teams do not.
const PEOPLE: [&str; 2] = ["29:", "8:"];

/// An `<at>` tag of a text.
struct AtTag<'a> {
    before: &'a str,
    /// The whole tag.
    tag: &'a str,
    name: &'a str,
    after: &'a str,
}

fn next_tag(text: &str) -> Option<AtTag<'_>> {
    let mut from = 0;
    loop {
        let start = from + text[from..].find(TAG)?;
        let attributes = start + TAG.len();
        // "<attachment": another tag.
        if text[attributes..].starts_with(|next: char| next == '>' || next.is_whitespace()) {
            let name = attributes + text[attributes..].find('>')? + 1;
            let name_end = name + text[name..].find(TAG_END)?;
            let end = name_end + TAG_END.len();
            return Some(AtTag {
                before: &text[..start],
                tag: &text[start..end],
                name: &text[name..name_end],
                after: &text[end..],
            });
        }
        from = attributes;
    }
}

/// The text as it was typed.
fn typed(text: &str) -> String {
    let references = [
        ("&nbsp;", " "),
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&#39;", "'"),
        ("&amp;", "&"),
    ];
    references
        .into_iter()
        .fold(text.to_owned(), |text, (reference, character)| {
            text.replace(reference, character)
        })
}

/// What follows a command's first word in a message to the bot: the people and groups it
/// mentions, and the text around them. The bot's own mention only says that the message is to it.
pub(crate) fn page_tokens(activity: &Value) -> Vec<PageToken> {
    let text_at = |value: &Value, name: &str| Some(value.get(name)?.as_str()?.to_owned());
    let bot = activity.pointer("/recipient/id").and_then(Value::as_str);
    let mut mentions: Vec<&Value> = activity
        .get("entities")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|entity| entity.get("type").and_then(Value::as_str) == Some("mention"))
        .collect();
    let mut tokens = Vec::new();
    let mut text = String::new();
    let mut rest = activity.get("text").and_then(Value::as_str).unwrap_or("");
    while let Some(tag) = next_tag(rest) {
        rest = tag.after;
        text.push_str(&typed(tag.before));
        // Two of one name are two mentions of one text, in order.
        let mention = mentions
            .iter()
            .position(|mention| mention.get("text").and_then(Value::as_str) == Some(tag.tag))
            .map(|at| mentions.remove(at));
        let mentioned = mention.and_then(|mention| mention.get("mentioned"));
        let id = mentioned.and_then(|mentioned| text_at(mentioned, "id"));
        let Some(id) = id.filter(|id| !id.is_empty()) else {
            text.push_str(&typed(tag.name));
            continue;
        };
        if Some(id.as_str()) == bot {
            continue;
        }
        if !text.is_empty() {
            tokens.push(PageToken::Text(mem::take(&mut text)));
        }
        tokens.push(if PEOPLE.iter().any(|start| id.starts_with(start)) {
            let name = mentioned.and_then(|mentioned| text_at(mentioned, "name"));
            let name = typed(name.as_deref().unwrap_or(tag.name)).trim().to_owned();
            PageToken::Person(MentionedPerson { id, name })
        } else {
            let name = typed(tag.name).trim().to_owned();
            PageToken::Group(MentionedGroup { name, id })
        });
    }
    text.push_str(&typed(rest));
    if !text.is_empty() {
        tokens.push(PageToken::Text(text));
    }
    without_first_word(tokens)
}

fn without_first_word(mut tokens: Vec<PageToken>) -> Vec<PageToken> {
    let Some(PageToken::Text(text)) = tokens.first_mut() else {
        return tokens;
    };
    let command = text.trim_start();
    *text = command
        .find(char::is_whitespace)
        .map_or_else(String::new, |end| command[end..].to_owned());
    if text.is_empty() {
        tokens.remove(0);
    }
    tokens
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn person(id: &str, name: &str) -> PageToken {
        PageToken::Person(MentionedPerson {
            id: id.to_owned(),
            name: name.to_owned(),
        })
    }

    fn text(text: &str) -> PageToken {
        PageToken::Text(text.to_owned())
    }

    /// The tokens of a message with these mentions: an id and a name each, tagged by the name.
    fn read(message: &str, mentions: &[(&str, &str)]) -> Vec<PageToken> {
        let mentions: Vec<Value> = mentions
            .iter()
            .map(|(id, name)| {
                json!({
                    "type": "mention", "text": format!("<at>{name}</at>"),
                    "mentioned": { "id": id, "name": name },
                })
            })
            .collect();
        page_tokens(&json!({
            "text": message, "recipient": { "id": "28:bot" }, "entities": mentions,
        }))
    }

    #[test]
    fn whom_a_message_mentions_is_told_from_what_it_says() {
        let bot = ("28:bot", "OneUptime");
        assert_eq!(
            read(
                "<at>OneUptime</at>&nbsp;page <at>Ada</at> and <at>Payments</at> checkout &lt;500&gt; &amp;lt;\n",
                &[bot, ("29:ada", "Ada"), ("tag-1", "Payments")],
            ),
            [
                text(" "),
                person("29:ada", "Ada"),
                text(" and "),
                PageToken::Group(MentionedGroup {
                    name: "Payments".to_owned(),
                    id: "tag-1".to_owned(),
                }),
                text(" checkout <500> &lt;\n"),
            ]
        );
        // Two people of one name, and the bot again within the message.
        assert_eq!(
            read(
                "page <at>Sam</at> <at>Sam</at> ask <at>OneUptime</at> too",
                &[("29:sam", "Sam"), ("8:orgid:sam", "Sam"), bot],
            ),
            [
                text(" "),
                person("29:sam", "Sam"),
                text(" "),
                person("8:orgid:sam", "Sam"),
                text(" ask  too"),
            ]
        );
    }

    #[test]
    fn what_mentions_nobody_is_text() {
        for (message, expected) in [
            ("page <at>Ada</at> help", vec![text(" Ada help")]),
            ("page <at>Ada", vec![text(" <at>Ada")]),
            (
                "page <attachment id=\"1\"></attachment> <atom>",
                vec![text(" <attachment id=\"1\"></attachment> <atom>")],
            ),
            ("  page  ", vec![text("  ")]),
            ("page", vec![]),
            ("", vec![]),
        ] {
            assert_eq!(read(message, &[]), expected, "{message}");
        }
        assert!(page_tokens(&json!({})).is_empty());
    }
}
