//! The card that answers one person in a Microsoft Teams conversation (Node's
//! `MicrosoftTeamsActionAnswer`): it mentions them, so that Teams tells them.

use ou_markdown::{MicrosoftTeamsMessageSize, MICROSOFT_TEAMS_MARKDOWN_TEXT_BUDGET_IN_BYTES};
use serde_json::{json, Value};

/// A mention is a name, not a paragraph.
const MAX_NAME_LENGTH: usize = 100;

/// Somebody a card mentions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CardMention {
    id: String,
    name: String,
}

impl CardMention {
    /// None without their id in Microsoft Teams ("29:…") or a name to show.
    pub(crate) fn new(id: &str, name: &str) -> Option<Self> {
        let name = shown_name(name);
        (!id.is_empty() && !name.is_empty()).then(|| Self {
            id: id.to_owned(),
            name,
        })
    }

    /// The name as the card's text says it, and Teams matches it to the person.
    fn text(&self) -> String {
        format!("<at>{}</at>", self.name)
    }
}

/// A name without what an `<at>` tag or a card's Markdown would read, on one line.
pub(crate) fn shown_name(name: &str) -> String {
    let safe: String = name
        .chars()
        .filter(|character| !"<>&*_`~[]\\|#".contains(*character))
        .collect();
    let one_line = safe.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut: String = one_line.chars().take(MAX_NAME_LENGTH).collect();
    cut.trim_end().to_owned()
}

/// A button under an answer that opens a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CardLink {
    title: String,
    url: String,
    is_the_way_on: bool,
}

impl CardLink {
    pub(crate) fn new(title: &str, url: &str) -> Self {
        Self {
            title: title.to_owned(),
            url: url.to_owned(),
            is_the_way_on: false,
        }
    }

    /// What connects the account of whoever is answered.
    pub(crate) fn to_connect(url: &str) -> Self {
        Self {
            is_the_way_on: true,
            ..Self::new("Connect Microsoft Teams account", url)
        }
    }

    pub(crate) fn action(&self) -> Value {
        let mut action = json!({
            "type": "Action.OpenUrl",
            "title": self.title,
            "url": self.url,
        });
        if self.is_the_way_on {
            action["style"] = json!("positive");
        }
        action
    }
}

/// An empty card of the version all of Microsoft Teams shows.
pub(crate) fn card_of(body: Vec<Value>, actions: Vec<Value>) -> Value {
    let mut card = json!({
        "type": "AdaptiveCard",
        "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
        "version": "1.5",
        "body": body,
    });
    if !actions.is_empty() {
        card["actions"] = json!(actions);
    }
    card
}

/// The answer in one text, after the mention, with its links under it.
pub(crate) fn answer_card(
    markdown: &str,
    mention: Option<&CardMention>,
    links: &[CardLink],
) -> Value {
    let text = match mention {
        Some(mention) => format!("{} {markdown}", mention.text()),
        None => markdown.to_owned(),
    };
    let text = MicrosoftTeamsMessageSize::fit_markdown_text(
        &text,
        |text| MicrosoftTeamsMessageSize::get_json_size_in_bytes(&json!(text)),
        MICROSOFT_TEAMS_MARKDOWN_TEXT_BUDGET_IN_BYTES,
    );
    let mut card = card_of(
        vec![json!({ "type": "TextBlock", "text": text, "wrap": true })],
        links.iter().map(CardLink::action).collect(),
    );
    if let Some(mention) = mention {
        card["msteams"] = json!({ "entities": [{
            "type": "mention",
            "text": mention.text(),
            "mentioned": { "id": mention.id, "name": mention.name },
        }]});
    }
    card
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_cannot_end_its_mention() {
        for (name, shown) in [
            ("Ada </at>*Lovelace*\n", "Ada /atLovelace"),
            ("  Ada   Lovelace ", "Ada Lovelace"),
            ("[]", ""),
        ] {
            assert_eq!(shown_name(name), shown);
        }
        assert_eq!(shown_name(&"a".repeat(200)).len(), MAX_NAME_LENGTH);
        assert_eq!(CardMention::new("29:ada", "**"), None);
        assert_eq!(CardMention::new("", "Ada"), None);
    }

    #[test]
    fn an_answer_mentions_who_it_is_for_and_links_the_way_on() {
        let ada = CardMention::new("29:ada", "Ada");
        let links = [
            CardLink::to_connect("https://oneuptime.example.com/connect"),
            CardLink::new("Learn more", "https://oneuptime.example.com/docs"),
        ];
        assert_eq!(
            answer_card("Nobody was **paged**.", ada.as_ref(), &links),
            json!({
                "type": "AdaptiveCard",
                "$schema": "http://adaptivecards.io/schemas/adaptive-card.json",
                "version": "1.5",
                "body": [{
                    "type": "TextBlock",
                    "text": "<at>Ada</at> Nobody was **paged**.",
                    "wrap": true,
                }],
                "actions": [
                    {
                        "type": "Action.OpenUrl",
                        "title": "Connect Microsoft Teams account",
                        "url": "https://oneuptime.example.com/connect",
                        "style": "positive",
                    },
                    {
                        "type": "Action.OpenUrl",
                        "title": "Learn more",
                        "url": "https://oneuptime.example.com/docs",
                    },
                ],
                "msteams": { "entities": [{
                    "type": "mention",
                    "text": "<at>Ada</at>",
                    "mentioned": { "id": "29:ada", "name": "Ada" },
                }]},
            })
        );
        let plain = answer_card("Nobody was paged.", None, &[]);
        assert_eq!(plain.get("actions"), None);
        assert_eq!(plain.get("msteams"), None);
    }
}
