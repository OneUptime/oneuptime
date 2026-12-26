//! The card an action leaves under the answer once it ran (Node's `WidgetBuilder.actionCard`,
//! #6968): what it made - the kind of record, its name, the line about what happened to it and
//! its facts - and the page that opens it. Every card's words are sentences and terms the
//! Dashboard says in the reader's language (`AIActionCardWords`), kept beside the same words in
//! English, which the exports print and an older Dashboard draws. A fact its heading or its
//! line already says is left out of both (`getFactsNotInHeading`).

use serde_json::{json, Map, Value};

use super::words::{PluralTemplate, Sentence};

/// What separates the parts of a card's line ("Severity: High · Started resolved").
pub(crate) const LINE_SEPARATOR: &str = " · ";

/// A monitor's card: its title, its kind and its facts' names (`AI_ACTION_CARD_KINDS`,
/// `AI_ACTION_CARD_FACTS`).
pub const MONITOR_SET_UP: &str = "Monitor set up";
pub const MONITOR_KIND: &str = "Monitor";
pub const ADDRESS_FACT: &str = "Address";
/// A metric, log or service monitor that opens an alert (`AI_ACTION_CARD_LINES.opensAlertsForTeam`).
pub const OPENS_ALERTS_FOR_TEAM: &str = "Opens alerts for your team";
/// How often a monitor is checked (`AI_ACTION_PLURAL_LINES.checkedEveryMinutes`).
const CHECKED_EVERY_MINUTES: PluralTemplate = PluralTemplate {
    one: "Checked every minute",
    other: "Checked every {{count}} minutes",
};

/// "Checked every 5 minutes", by the count.
pub fn checked_every_minutes(minutes: i64) -> Sentence {
    Sentence::counting(CHECKED_EVERY_MINUTES, minutes, Vec::new())
}

/// A part of a card's line: a sentence, or data as written.
#[derive(Debug, Clone, PartialEq)]
pub enum LinePart {
    /// A sentence the Dashboard says in the reader's language.
    Sentence(Sentence),
    /// Data, as written.
    Text(String),
}

impl LinePart {
    fn to_json(&self) -> Value {
        match self {
            Self::Sentence(sentence) => sentence.to_json(),
            Self::Text(text) => json!(text),
        }
    }

    fn english(&self) -> String {
        match self {
            Self::Sentence(sentence) => sentence.english(),
            Self::Text(text) => text.clone(),
        }
    }
}

/// A fact's value (`AIActionCardValue`).
#[derive(Debug, Clone, PartialEq)]
pub enum FactValue {
    /// Data, as written: an address, a link.
    Text(String),
    /// Sentences listed as the reader's language lists them.
    List(Vec<Sentence>),
}

impl FactValue {
    fn to_json(&self) -> Value {
        match self {
            Self::Text(text) => json!(text),
            Self::List(items) => {
                json!({ "list": items.iter().map(Sentence::to_json).collect::<Vec<_>>() })
            }
        }
    }

    fn english(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::List(items) => items
                .iter()
                .map(Sentence::english)
                .collect::<Vec<_>>()
                .join(", "),
        }
    }
}

/// A fact of a card: its name, a term, and its value (`aiActionCardFact`).
#[derive(Debug, Clone, PartialEq)]
pub struct CardFact {
    /// Its name (`AI_ACTION_CARD_FACTS`).
    pub label: &'static str,
    /// Its value.
    pub value: FactValue,
}

impl CardFact {
    /// A fact of data, as written.
    pub fn text(label: &'static str, value: impl Into<String>) -> Self {
        Self {
            label,
            value: FactValue::Text(value.into()),
        }
    }
}

/// The card an action left (`WidgetBuilder.actionCard`'s parameters).
#[derive(Debug, Clone, PartialEq)]
pub struct ActionCard {
    /// What happened, as the card's title: "Monitor set up".
    pub title: &'static str,
    /// The record by its name, data in every language.
    pub heading: String,
    /// The kind of record (`AI_ACTION_CARD_KINDS`): "Monitor".
    pub kind: &'static str,
    /// The line under the heading, its parts one after another.
    pub line: Vec<LinePart>,
    /// Its facts, when it has a list of them.
    pub facts: Option<Vec<CardFact>>,
    /// The page that opens what it made (`AIChatCitationTarget`).
    pub link: Option<Value>,
    /// The test page the card offers once its record exists (`AIChatTestPageOffer`).
    pub test_page: Option<Value>,
}

/// Text as a card compares it: trimmed, in lower case (`normalize`).
fn normalize(text: &str) -> String {
    text.trim().to_lowercase()
}

/// A line and each of its parts, as compared (`getComparableParts`).
fn comparable_parts(line: &str) -> Vec<String> {
    let shown = normalize(line);
    if shown.is_empty() {
        return Vec::new();
    }
    let mut parts = vec![shown.clone()];
    parts.extend(
        shown
            .split(LINE_SEPARATOR)
            .map(|part| part.trim().to_string()),
    );
    parts
}

/// Whether the heading or the line says a fact already (`getFactsNotInHeading`): its value is
/// the heading or one of its parts, or the line's - alone, or after the fact's name.
pub(crate) fn is_said_already(label: &str, value: &str, heading: &str, line: &str) -> bool {
    let shown_value = normalize(value);
    if shown_value.is_empty() {
        return false;
    }
    if comparable_parts(heading).contains(&shown_value) {
        return true;
    }
    let shown_label = normalize(label);
    let parts = comparable_parts(line);
    parts.contains(&shown_value)
        || (!shown_label.is_empty()
            && (parts.contains(&format!("{shown_label}: {shown_value}"))
                || parts.contains(&format!("{shown_label} {shown_value}"))))
}

impl ActionCard {
    /// The card as an answer keeps it (`AIChatWidget` of type `ResourceCard`, drawn as done):
    /// `id` and `citationId` are the answer's to give it.
    pub fn to_widget(&self, id: &str, citation_id: &str) -> Value {
        let line = self
            .line
            .iter()
            .map(LinePart::english)
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(LINE_SEPARATOR);
        let kept: Vec<&CardFact> = self
            .facts
            .iter()
            .flatten()
            .filter(|fact| {
                !is_said_already(fact.label, &fact.value.english(), &self.heading, &line)
            })
            .collect();
        let mut words = Map::new();
        words.insert("kind".to_string(), json!({ "term": self.kind }));
        if !self.line.is_empty() {
            words.insert(
                "line".to_string(),
                Value::Array(self.line.iter().map(LinePart::to_json).collect()),
            );
        }
        if self.facts.is_some() {
            words.insert(
                "facts".to_string(),
                Value::Array(
                    kept.iter()
                        .map(|fact| json!({ "label": { "term": fact.label }, "value": fact.value.to_json() }))
                        .collect(),
                ),
            );
        }
        let mut data = Map::new();
        data.insert("resourceType".to_string(), json!(self.kind));
        data.insert("heading".to_string(), json!(self.heading));
        if !line.is_empty() {
            data.insert("subheading".to_string(), json!(line));
        }
        data.insert(
            "fields".to_string(),
            Value::Array(
                kept.iter()
                    .map(|fact| json!({ "label": fact.label, "value": fact.value.english() }))
                    .collect(),
            ),
        );
        data.insert("words".to_string(), Value::Object(words));
        data.insert("origin".to_string(), json!("Write"));
        if let Some(link) = &self.link {
            data.insert("link".to_string(), link.clone());
        }
        if let Some(test_page) = &self.test_page {
            data.insert("testPage".to_string(), test_page.clone());
        }
        json!({
            "id": id,
            "type": "ResourceCard",
            "title": self.title,
            "data": Value::Object(data),
            "citationId": citation_id,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setup_actions::words::{text, PluralTemplate};

    #[test]
    fn a_card_keeps_its_words_and_their_english() {
        let card = ActionCard {
            title: "Monitor set up",
            heading: "example.com".to_string(),
            kind: "Monitor",
            line: vec![LinePart::Sentence(Sentence::counting(
                PluralTemplate {
                    one: "Checked every minute",
                    other: "Checked every {{count}} minutes",
                },
                5,
                Vec::new(),
            ))],
            facts: Some(vec![CardFact::text("Address", "https://example.com")]),
            link: Some(json!({ "type": "MonitorView", "params": { "monitorId": "m-1" } })),
            test_page: Some(json!({ "kind": "self" })),
        };
        let widget = card.to_widget("W1", "C2");
        assert_eq!(widget["id"], "W1");
        assert_eq!(widget["citationId"], "C2");
        assert_eq!(widget["type"], "ResourceCard");
        assert_eq!(widget["title"], "Monitor set up");
        let data = &widget["data"];
        assert_eq!(data["resourceType"], "Monitor");
        assert_eq!(data["heading"], "example.com");
        assert_eq!(data["subheading"], "Checked every 5 minutes");
        assert_eq!(
            data["fields"],
            json!([{ "label": "Address", "value": "https://example.com" }])
        );
        assert_eq!(data["origin"], "Write");
        assert_eq!(data["testPage"], json!({ "kind": "self" }));
        assert_eq!(
            data["words"],
            json!({
                "kind": { "term": "Monitor" },
                "line": [{ "template": "Checked every {{count}} minutes", "count": 5 }],
                "facts": [{ "label": { "term": "Address" }, "value": "https://example.com" }]
            })
        );
    }

    #[test]
    fn a_fact_the_heading_or_the_line_says_is_left_out_of_both() {
        let card = ActionCard {
            title: "Status page published",
            heading: "Acme Status".to_string(),
            kind: "Status page",
            line: vec![
                LinePart::Sentence(Sentence::of("Shown: {{name}}", vec![("name", text("API"))])),
                LinePart::Text("Public".to_string()),
            ],
            facts: Some(vec![
                CardFact::text("Public link", " acme status "),
                CardFact::text("Shown", "API"),
                CardFact::text("Visibility", "Public"),
                CardFact::text("Owner", "Ops"),
            ]),
            link: None,
            test_page: None,
        };
        let widget = card.to_widget("W1", "C1");
        assert_eq!(widget["data"]["subheading"], "Shown: API · Public");
        assert_eq!(
            widget["data"]["fields"],
            json!([{ "label": "Owner", "value": "Ops" }])
        );
        assert_eq!(
            widget["data"]["words"]["facts"],
            json!([{ "label": { "term": "Owner" }, "value": "Ops" }])
        );
        assert!(widget["data"].get("link").is_none());
    }
}
