//! What an action's card says (Node's `Types/AI/AIActionWords`): each line a sentence - its
//! English template, which every Dashboard locale words, and what fills it - kept on the action
//! as `words`, and written in English for the action's own `title` and `description`, which the
//! model reads in a turn's history and the exports print.

use serde_json::{json, Map, Value};

/// A template that counts, in English (`PluralTemplate`): its form for one and for any other
/// count. The Dashboard words the `other` form, with the count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PluralTemplate {
    /// Said of one.
    pub one: &'static str,
    /// Said of any other count.
    pub other: &'static str,
}

/// What fills a sentence's placeholder.
#[derive(Debug, Clone, PartialEq)]
pub enum SentenceValue {
    /// Data, drawn as written: a name, an address.
    Text(String),
    /// A figure, written the reader's way (`AIActionFigure`).
    Figure(i64),
    /// A number, kept and drawn as it is: a port, a count of days.
    Number(f64),
    /// A share of a hundred, written the reader's way (`AIActionFigure` with `isPercent`).
    Percent(f64),
    /// Sentences listed as the reader's language lists them (`AIActionList`).
    List(Vec<Sentence>),
    /// A word the reader's language says its own way (`AIActionTerm`): "Untitled".
    Term(&'static str),
}

/// One sentence of a card (`AIActionSentence`).
#[derive(Debug, Clone, PartialEq)]
pub struct Sentence {
    /// The English template (a plural template's `other` form).
    pub template: &'static str,
    /// The form for one, of a template that counts.
    pub one: Option<&'static str>,
    /// The count that picks a counting template's form.
    pub count: Option<i64>,
    /// What fills the placeholders, by name, in order.
    pub values: Vec<(&'static str, SentenceValue)>,
}

impl Sentence {
    /// A sentence with nothing to fill (`aiActionSentence(template)`).
    pub fn plain(template: &'static str) -> Self {
        Self {
            template,
            one: None,
            count: None,
            values: Vec::new(),
        }
    }

    /// A sentence of `template` filled with `values` (`aiActionSentence(template, values)`).
    pub fn of(template: &'static str, values: Vec<(&'static str, SentenceValue)>) -> Self {
        Self {
            values,
            ..Self::plain(template)
        }
    }

    /// A sentence that counts (`aiActionPluralSentence`).
    pub fn counting(
        template: PluralTemplate,
        count: i64,
        values: Vec<(&'static str, SentenceValue)>,
    ) -> Self {
        Self {
            template: template.other,
            one: Some(template.one),
            count: Some(count),
            values,
        }
    }

    /// The sentence as the action keeps it: `{template, count?, values?}`.
    pub fn to_json(&self) -> Value {
        let mut sentence = Map::new();
        sentence.insert("template".to_string(), json!(self.template));
        if let Some(count) = self.count {
            sentence.insert("count".to_string(), json!(count));
        }
        if !self.values.is_empty() {
            let values: Map<String, Value> = self
                .values
                .iter()
                .map(|(name, value)| {
                    let value = match value {
                        SentenceValue::Text(text) => json!(text),
                        SentenceValue::Figure(figure) => json!({ "figure": figure }),
                        SentenceValue::Number(number) => number_value(*number),
                        SentenceValue::Percent(figure) => {
                            json!({ "figure": number_value(*figure), "isPercent": true })
                        }
                        SentenceValue::List(items) => {
                            json!({ "list": items.iter().map(Sentence::to_json).collect::<Vec<_>>() })
                        }
                        SentenceValue::Term(term) => json!({ "term": term }),
                    };
                    ((*name).to_string(), value)
                })
                .collect();
            sentence.insert("values".to_string(), Value::Object(values));
        }
        Value::Object(sentence)
    }

    /// The sentence in English (`describeAIActionSentence` with the English translator).
    pub fn english(&self) -> String {
        let template = match (self.one, self.count) {
            (Some(one), Some(1)) => one,
            _ => self.template,
        };
        let mut text = template.to_string();
        if let Some(count) = self.count {
            text = text.replace("{{count}}", &english_number(count));
        }
        for (name, value) in &self.values {
            let written = match value {
                SentenceValue::Text(text) => text.clone(),
                SentenceValue::Figure(figure) => english_number(*figure),
                SentenceValue::Number(number) => super::monitor_records::js_number_text(*number),
                SentenceValue::Percent(figure) => format!(
                    "{}%",
                    super::monitor_records::js_number_text((figure * 100.0).round() / 100.0 + 0.0)
                ),
                // Listed with the language's own separator (`formatList`).
                SentenceValue::List(items) => items
                    .iter()
                    .map(Sentence::english)
                    .collect::<Vec<_>>()
                    .join(", "),
                SentenceValue::Term(term) => (*term).to_string(),
            };
            text = text.replace(&format!("{{{{{name}}}}}"), &written);
        }
        text
    }
}

/// A number as English writes it: digits in groups of three.
pub fn english_number(number: i64) -> String {
    let digits = number.unsigned_abs().to_string();
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    if number < 0 {
        format!("-{grouped}")
    } else {
        grouped
    }
}

/// Text that fills a placeholder.
pub fn text(value: impl Into<String>) -> SentenceValue {
    SentenceValue::Text(value.into())
}

/// Text that fills a placeholder in quotes, as `JSON.stringify` writes it: a name.
pub fn json_text(value: &str) -> SentenceValue {
    SentenceValue::Text(serde_json::to_string(value).unwrap_or_else(|_| format!("\"{value}\"")))
}

/// A number that fills a placeholder as it is.
pub fn number(value: f64) -> SentenceValue {
    SentenceValue::Number(value)
}

/// A share of a hundred that fills a placeholder (`aiActionFigure(figure, { isPercent })`).
pub fn percent(value: f64) -> SentenceValue {
    SentenceValue::Percent(value)
}

/// A word that fills a placeholder, which the reader's language says its own way
/// (`aiActionTerm`).
pub fn term(value: &'static str) -> SentenceValue {
    SentenceValue::Term(value)
}

/// Sentences that fill a placeholder as a list (`aiActionList`).
pub fn list(items: Vec<Sentence>) -> SentenceValue {
    SentenceValue::List(items)
}

/// A number as JSON keeps it: a whole number as one.
pub fn number_json(value: f64) -> Value {
    number_value(value)
}

/// A number as JSON keeps it: a whole number as one.
fn number_value(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        // A whole number within JavaScript's safe range: the cast is exact.
        json!(value as i64)
    } else {
        serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number)
    }
}

/// Sentences in English, joined as English joins them (`joinAIActionSentences`).
pub fn english_lines(sentences: &[Sentence]) -> String {
    sentences
        .iter()
        .map(Sentence::english)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// What an action's card says: its title, its line and the arguments those say in words
/// (`AIActionWords`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CardWords {
    /// The title.
    pub title: Option<Sentence>,
    /// The line under it.
    pub description: Vec<Sentence>,
    /// The arguments the title names by name, which the card's line of arguments leaves out.
    pub named_arguments: Vec<String>,
    /// The arguments the line says in words, which the card's line of arguments leaves out.
    pub described_arguments: Vec<String>,
}

impl CardWords {
    /// `words` as the action keeps them, when there is a title.
    pub fn to_json(&self) -> Option<Value> {
        let title = self.title.as_ref()?;
        let mut words = Map::new();
        words.insert("title".to_string(), title.to_json());
        if !self.description.is_empty() {
            words.insert(
                "description".to_string(),
                Value::Array(self.description.iter().map(Sentence::to_json).collect()),
            );
            if !self.described_arguments.is_empty() {
                words.insert(
                    "describedArguments".to_string(),
                    json!(self.described_arguments),
                );
            }
        }
        if !self.named_arguments.is_empty() {
            words.insert("namedArguments".to_string(), json!(self.named_arguments));
        }
        Some(Value::Object(words))
    }

    /// The title and the line in English (`describeAIActionWords`).
    pub fn english(&self, fallback_title: &str) -> (String, Option<String>) {
        let title = self
            .title
            .as_ref()
            .map_or_else(|| fallback_title.to_string(), Sentence::english);
        let description = english_lines(&self.description);
        (title, (!description.is_empty()).then_some(description))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHECKS: PluralTemplate = PluralTemplate {
        one: "A website monitor checks {{url}} every minute.",
        other: "A website monitor checks {{url}} every {{count}} minutes.",
    };

    #[test]
    fn a_counting_sentence_is_kept_by_its_other_form_and_said_by_its_count() {
        let five = Sentence::counting(CHECKS, 5, vec![("url", text("https://example.com"))]);
        assert_eq!(
            five.to_json(),
            json!({
                "template": "A website monitor checks {{url}} every {{count}} minutes.",
                "count": 5,
                "values": { "url": "https://example.com" }
            })
        );
        assert_eq!(
            five.english(),
            "A website monitor checks https://example.com every 5 minutes."
        );
        let one = Sentence::counting(CHECKS, 1, vec![("url", text("https://example.com"))]);
        assert_eq!(
            one.english(),
            "A website monitor checks https://example.com every minute."
        );
    }

    #[test]
    fn a_figure_is_kept_as_a_figure_and_written_in_english_digits() {
        let sentence = Sentence::of(
            "A status change needs {{required}} of {{count}} connected probes to agree.",
            vec![
                ("required", SentenceValue::Figure(2)),
                ("count", SentenceValue::Figure(1200)),
            ],
        );
        assert_eq!(
            sentence.to_json()["values"],
            json!({ "required": { "figure": 2 }, "count": { "figure": 1200 } })
        );
        assert_eq!(
            sentence.english(),
            "A status change needs 2 of 1,200 connected probes to agree."
        );
    }

    #[test]
    fn a_number_is_kept_as_it_is_and_a_name_in_quotes() {
        let sentence = Sentence::of(
            "Set up {{kind}} monitor {{monitor}} on port {{port}}, {{days}} days.",
            vec![
                ("kind", text("port")),
                ("monitor", json_text("db \"main\"")),
                ("port", number(5432.0)),
                ("days", number(0.5)),
            ],
        );
        assert_eq!(
            sentence.to_json()["values"],
            json!({ "kind": "port", "monitor": "\"db \\\"main\\\"\"", "port": 5432, "days": 0.5 })
        );
        assert_eq!(
            sentence.english(),
            "Set up port monitor \"db \\\"main\\\"\" on port 5432, 0.5 days."
        );
    }

    #[test]
    fn a_percent_and_a_list_are_kept_as_node_keeps_them() {
        let sentence = Sentence::of(
            "Target: {{target}}, of {{monitors}}.",
            vec![
                ("target", percent(99.987)),
                (
                    "monitors",
                    list(vec![
                        Sentence::of("{{name}}", vec![("name", json_text("API"))]),
                        Sentence::of("{{name}}", vec![("name", json_text("Web"))]),
                    ]),
                ),
            ],
        );
        assert_eq!(
            sentence.to_json()["values"],
            json!({
                "target": { "figure": 99.987, "isPercent": true },
                "monitors": { "list": [
                    { "template": "{{name}}", "values": { "name": "\"API\"" } },
                    { "template": "{{name}}", "values": { "name": "\"Web\"" } }
                ] }
            })
        );
        assert_eq!(sentence.english(), "Target: 99.99%, of \"API\", \"Web\".");
    }

    #[test]
    fn a_card_without_a_title_keeps_no_words_and_is_named_by_its_tool() {
        let words = CardWords::default();
        assert_eq!(words.to_json(), None);
        assert_eq!(
            words.english("set_up_website_monitoring"),
            ("set_up_website_monitoring".to_string(), None)
        );
    }
}
