//! What a read says it looked at and leaves under an answer (Node's `ReadTableWords`,
//! `ReadCardWords` and `WidgetBuilder`): the label of its source, and a table, a chart, a list of
//! incidents, alerts or exceptions, a trace's waterfall or a record's card.
//!
//! What was read is data, kept as it is. All else - a title, the line under it, "Disabled", the
//! names of a card's facts - is OneUptime's own: sentences and terms the Dashboard says in the
//! reader's language (`Types/AI/AIReadTableWords` and `AIActionWords`), kept beside the same
//! words in English, which the exports print and a model reads.

pub mod shown;

use serde_json::{json, Map, Value};

use crate::setup_actions::cards::{is_said_already, LINE_SEPARATOR};
use crate::setup_actions::words::{Sentence, SentenceValue};

/// What a read looked at, as its source says it under an answer.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadLabel {
    text: String,
    words: Option<Sentence>,
}

impl ReadLabel {
    /// In English.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// As the Dashboard says it in the reader's language, when it has words for it.
    pub fn words(&self) -> Option<Value> {
        self.words.as_ref().map(Sentence::to_json)
    }

    /// Within another sentence.
    pub(crate) fn as_value(&self) -> SentenceValue {
        match &self.words {
            Some(words) => SentenceValue::List(vec![words.clone()]),
            None => SentenceValue::Text(self.text.clone()),
        }
    }
}

impl From<Sentence> for ReadLabel {
    fn from(sentence: Sentence) -> Self {
        Self {
            text: sentence.english(),
            words: Some(sentence),
        }
    }
}

impl From<String> for ReadLabel {
    fn from(text: String) -> Self {
        Self { text, words: None }
    }
}

impl From<&str> for ReadLabel {
    fn from(text: &str) -> Self {
        Self::from(text.to_owned())
    }
}

/// A cell of a table, or a part of a card.
#[derive(Debug, Clone, PartialEq)]
pub enum Shown {
    /// What was read, as it is: a name, a status the project chose, an address.
    Data(Value),
    /// A word of OneUptime's, a figure, a moment or a list.
    Word(SentenceValue),
    /// A sentence of OneUptime's.
    Said(Sentence),
}

impl Shown {
    /// In English, or as it was read.
    pub fn english(&self) -> Value {
        match self {
            // A whole number is written as one: 15, not 15.0.
            Self::Data(Value::Number(figure)) if figure.is_f64() => {
                figure.as_f64().map_or(Value::Null, number)
            }
            Self::Data(value) => value.clone(),
            Self::Word(word) => json!(word.english()),
            Self::Said(sentence) => json!(sentence.english()),
        }
    }

    fn english_text(&self) -> String {
        match self.english() {
            Value::String(text) => text,
            Value::Null => String::new(),
            other => other.to_string(),
        }
    }

    /// As the Dashboard says it; none for data in a table, which it draws as stored.
    fn words(&self) -> Option<Value> {
        match self {
            Self::Data(_) => None,
            Self::Word(word) => Some(word.to_json()),
            Self::Said(sentence) => Some(sentence.to_json()),
        }
    }

    /// As a card's words hold it, data among them.
    fn in_words(&self) -> Value {
        self.words().unwrap_or_else(|| json!(self.english_text()))
    }
}

impl From<Value> for Shown {
    fn from(value: Value) -> Self {
        Self::Data(value)
    }
}

impl From<Sentence> for Shown {
    fn from(sentence: Sentence) -> Self {
        Self::Said(sentence)
    }
}

impl From<SentenceValue> for Shown {
    fn from(word: SentenceValue) -> Self {
        Self::Word(word)
    }
}

/// A column of a table: its cells' key, its name, which the Dashboard says in the reader's
/// language, and how it draws them.
#[derive(Debug, Clone, PartialEq)]
pub struct Column {
    key: &'static str,
    title: String,
    drawn_as: &'static str,
}

impl Column {
    /// A column of text.
    pub fn text(key: &'static str, title: impl Into<String>) -> Self {
        Self::drawn(key, title, "text")
    }

    /// A column of numbers.
    pub fn number(key: &'static str, title: impl Into<String>) -> Self {
        Self::drawn(key, title, "number")
    }

    /// A column of moments (ISO 8601), written in the reader's time.
    pub fn date(key: &'static str, title: impl Into<String>) -> Self {
        Self::drawn(key, title, "date")
    }

    fn drawn(key: &'static str, title: impl Into<String>, drawn_as: &'static str) -> Self {
        Self {
            key,
            title: title.into(),
            drawn_as,
        }
    }

    /// The key of its cells.
    pub fn key(&self) -> &'static str {
        self.key
    }
}

/// One line of a chart, or one part of its bars: its name and its points, each a moment
/// (ISO 8601) and a value.
#[derive(Debug, Clone, PartialEq)]
pub struct Series {
    /// Its name: data.
    pub name: String,
    /// Its points, in order; none where there was no value.
    pub points: Vec<(String, Option<f64>)>,
}

/// Which records a list is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordList {
    /// Incidents, each opened by its `id`.
    Incidents,
    /// Alerts, each opened by its `id`.
    Alerts,
    /// Exceptions.
    Exceptions,
}

/// What a read leaves under an answer (`AIChatWidget`). The answer gives it its id and its source.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadWidget {
    kind: &'static str,
    title: String,
    description: Option<String>,
    /// Its title and line, and a table's cells, as the Dashboard says them (`tableWords`).
    words: Map<String, Value>,
    data: Map<String, Value>,
}

impl ReadWidget {
    fn titled(kind: &'static str, title: &Sentence, data: Value) -> Self {
        Self {
            kind,
            title: title.english(),
            description: None,
            words: Map::from_iter([("title".to_owned(), title.to_json())]),
            data: match data {
                Value::Object(data) => data,
                _ => Map::new(),
            },
        }
    }

    /// A table: `rows` give their cells in the order of `columns`.
    pub fn table(title: &Sentence, columns: &[Column], rows: Vec<Vec<Shown>>) -> Self {
        let named: Vec<Value> = columns
            .iter()
            .map(|column| json!({ "key": column.key, "title": column.title, "type": column.drawn_as }))
            .collect();
        let of_each = |cell_of: &dyn Fn(&Shown) -> Option<Value>| -> Vec<Value> {
            rows.iter()
                .map(|row| {
                    let cells = columns.iter().zip(row).filter_map(|(column, cell)| {
                        cell_of(cell).map(|value| (column.key.to_owned(), value))
                    });
                    Value::Object(cells.collect())
                })
                .collect()
        };
        let stored = of_each(&|cell| Some(cell.english()).filter(|value| !value.is_null()));
        let worded = of_each(&Shown::words);
        let mut table = Self::titled("Table", title, json!({ "columns": named, "rows": stored }));
        table.words.insert("cells".to_owned(), Value::Array(worded));
        table
    }

    /// A chart of lines over time.
    pub fn lines_over_time(title: &Sentence, series: &[Series]) -> Self {
        let data = json!({ "series": points_of(series), "xIsTime": true });
        Self::titled("TimeSeriesChart", title, data)
    }

    /// A chart of bars over time, each made of the parts `series` names, one on another.
    pub fn bars_over_time(title: &Sentence, series: &[Series]) -> Self {
        let data = json!({ "series": points_of(series), "stacked": true, "xIsTime": true });
        Self::titled("BarChart", title, data)
    }

    /// A trace: each of `spans` as the Dashboard draws one (`AIChatWidgetSpan`).
    pub fn trace(title: &Sentence, spans: Vec<Value>, total_ms: f64) -> Self {
        let data = json!({ "spans": spans, "totalDurationMs": number(total_ms) });
        Self::titled("TraceWaterfall", title, data)
    }

    /// A list of records, each with the fields the Dashboard draws of one.
    pub fn records(of: RecordList, title: &Sentence, items: Vec<Value>) -> Self {
        let kind = match of {
            RecordList::Incidents => "IncidentList",
            RecordList::Alerts => "AlertList",
            RecordList::Exceptions => "ExceptionList",
        };
        Self::titled(kind, title, json!({ "items": items }))
    }

    /// With a sentence under its title.
    #[must_use]
    pub fn saying(mut self, line: &Sentence) -> Self {
        self.description = Some(line.english());
        self.words.insert("description".to_owned(), line.to_json());
        self
    }

    /// With data under its title, as written: what somebody described it as.
    #[must_use]
    pub fn noting(mut self, text: Option<String>) -> Self {
        self.description = text.filter(|text| !text.is_empty());
        self
    }

    /// With the page Open leads to (`AIChatCitationTarget`).
    #[must_use]
    pub fn opening(self, page: Value) -> Self {
        self.with("link", page)
    }

    /// With one more field the Dashboard draws its kind by, such as a chart's `unit`; nothing for
    /// a value that is null.
    #[must_use]
    pub fn with(mut self, field: &str, value: Value) -> Self {
        if !value.is_null() {
            self.data.insert(field.to_owned(), value);
        }
        self
    }

    /// As an answer keeps it.
    pub fn to_json(&self) -> Value {
        let mut data = self.data.clone();
        if !self.words.is_empty() {
            data.insert("tableWords".to_owned(), Value::Object(self.words.clone()));
        }
        let mut widget = Map::from_iter([
            ("id".to_owned(), json!("")),
            ("type".to_owned(), json!(self.kind)),
            ("title".to_owned(), json!(self.title)),
        ]);
        if let Some(description) = &self.description {
            widget.insert("description".to_owned(), json!(description));
        }
        widget.insert("data".to_owned(), Value::Object(data));
        Value::Object(widget)
    }
}

/// A record as a read shows it: drawn plain, for nothing was done to it (`resourceCard`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ReadCard {
    /// The card's title.
    pub title: String,
    /// The record by its name.
    pub heading: String,
    /// The kind of record (`AI_READ_CARD_KINDS`, `AI_ACTION_CARD_KINDS`).
    pub kind: &'static str,
    /// The line under its name, its parts one after another.
    pub line: Vec<Shown>,
    /// Its facts, each a name and a value. One the heading or the line says already is left out.
    pub facts: Vec<(Shown, Shown)>,
    /// The status's own colour ("#ef4444"), drawn beside the line that names it.
    pub status_color: Option<String>,
}

impl From<ReadCard> for ReadWidget {
    fn from(card: ReadCard) -> Self {
        let line = card
            .line
            .iter()
            .map(Shown::english_text)
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(LINE_SEPARATOR);
        let kept: Vec<&(Shown, Shown)> = card
            .facts
            .iter()
            .filter(|(name, value)| {
                let (name, value) = (name.english_text(), value.english_text());
                !is_said_already(&name, &value, &card.heading, &line)
            })
            .collect();
        let mut words = Map::from_iter([("kind".to_owned(), json!({ "term": card.kind }))]);
        if !card.line.is_empty() {
            let parts = card.line.iter().map(Shown::in_words).collect();
            words.insert("line".to_owned(), Value::Array(parts));
        }
        let facts = kept
            .iter()
            .map(|(name, value)| json!({ "label": name.in_words(), "value": value.in_words() }))
            .collect();
        words.insert("facts".to_owned(), Value::Array(facts));
        let fields: Vec<Value> = kept
            .iter()
            .map(|(name, value)| {
                json!({ "label": name.english_text(), "value": value.english_text() })
            })
            .collect();
        let mut data = Map::from_iter([
            ("resourceType".to_owned(), json!(card.kind)),
            ("heading".to_owned(), json!(card.heading)),
            ("fields".to_owned(), json!(fields)),
            ("words".to_owned(), Value::Object(words)),
            ("origin".to_owned(), json!("Read")),
        ]);
        if !line.is_empty() {
            data.insert("subheading".to_owned(), json!(line));
            if let Some(color) = card.status_color.filter(|color| is_hex_color(color)) {
                data.insert("statusColor".to_owned(), json!(color));
            }
        }
        Self {
            kind: "ResourceCard",
            title: card.title,
            description: None,
            words: Map::new(),
            data,
        }
    }
}

/// `widget` as an answer keeps it: its `id` among the answer's, and the source it was read from.
pub(crate) fn of_source(mut widget: Value, id: &str, citation_id: &str) -> Value {
    if let Some(widget) = widget.as_object_mut() {
        widget.insert("id".to_owned(), json!(id));
        widget.insert("citationId".to_owned(), json!(citation_id));
    }
    widget
}

/// The lines of a chart over time, each from its first moment to its last, whatever order its
/// points were read in.
fn points_of(series: &[Series]) -> Vec<Value> {
    series
        .iter()
        .map(|line| {
            let mut points: Vec<&(String, Option<f64>)> = line.points.iter().collect();
            points.sort_by(|a, b| a.0.cmp(&b.0));
            let points: Vec<Value> = points
                .into_iter()
                .map(|(x, y)| json!({ "x": x, "y": y.map(number) }))
                .collect();
            json!({ "name": line.name, "points": points })
        })
        .collect()
}

fn number(value: f64) -> Value {
    crate::setup_actions::words::number_json(value)
}

/// "#rgb" or "#rrggbb": the Dashboard draws no other.
fn is_hex_color(text: &str) -> bool {
    text.strip_prefix('#').is_some_and(|digits| {
        matches!(digits.len(), 3 | 6) && digits.bytes().all(|byte| byte.is_ascii_hexdigit())
    })
}

#[cfg(test)]
#[path = "read_widgets_tests.rs"]
mod tests;
