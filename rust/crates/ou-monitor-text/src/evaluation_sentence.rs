//! A sentence the monitor engine writes about a check, for each reader to read in their own
//! language (`EvaluationSentence.ts`).
//!
//! "Response Status Code was 500, at or above the 400 threshold." is kept as this English, which
//! emails, chats and the API give, and beside it as the template it was filled from with its
//! values: the Dashboard fills it again in its reader's language. Its locale files have every
//! template as a key, so each is written here in one literal, word for word as it is there.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;

/// An English template with its `{{placeholders}}` and what goes in them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvaluationSentence {
    template: Cow<'static, str>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    values: BTreeMap<Cow<'static, str>, SentenceValue>,
    /// How a sentence about a number of things reads for one of them; `template` is for the rest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    one: Option<Cow<'static, str>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    count: Option<Number>,
}

/// What a placeholder of an [`EvaluationSentence`] stands for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SentenceValue {
    /// A name, a number with its unit, what a check read: the same in every language.
    Text(String),
    /// A word of OneUptime's that each language has: a check's name, "true".
    Term {
        term: String,
        /// Written as the middle of a sentence takes it: "using average".
        #[serde(default, rename = "inSentence", skip_serializing_if = "is_false")]
        in_sentence: bool,
    },
    /// A moment, written in the reader's time zone.
    Time { time: String },
    /// A sentence inside this one.
    Part(Box<EvaluationSentence>),
}

fn is_false(flag: &bool) -> bool {
    !flag
}

impl EvaluationSentence {
    pub fn new(template: &'static str) -> Self {
        Self {
            template: Cow::Borrowed(template),
            values: BTreeMap::new(),
            one: None,
            count: None,
        }
    }

    /// A sentence about `count` things, which also fills its `{{count}}`.
    pub fn counted(one: &'static str, other: &'static str, count: f64) -> Self {
        let count = match ou_config::js::json_number(count) {
            Value::Number(count) => Some(count),
            _ => None,
        };
        Self {
            one: count.is_some().then_some(Cow::Borrowed(one)),
            count,
            ..Self::new(other)
        }
    }

    pub fn with(mut self, placeholder: &'static str, value: impl Into<SentenceValue>) -> Self {
        self.values.insert(Cow::Borrowed(placeholder), value.into());
        self
    }

    /// Several sentences in a row, "A, B": no words of its own, so it is the same in every
    /// language. One is itself.
    pub fn list(mut parts: Vec<Self>) -> Self {
        if parts.len() == 1 {
            return parts.remove(0);
        }
        let names = (0..parts.len()).map(|index| format!("part{index}"));
        let values: BTreeMap<Cow<'static, str>, SentenceValue> = names
            .zip(parts)
            .map(|(name, part)| (Cow::Owned(name), part.into()))
            .collect();
        let template: Vec<String> = (0..values.len())
            .map(|index| format!("{{{{part{index}}}}}"))
            .collect();
        Self {
            template: Cow::Owned(template.join(", ")),
            values,
            ..Self::new("")
        }
    }

    /// The sentence in English.
    pub fn english(&self) -> String {
        let count = self.count.as_ref().and_then(Number::as_f64);
        let template = match &self.one {
            Some(one) if count == Some(1.0) => one,
            _ => &self.template,
        };
        let mut english = String::new();
        let mut rest: &str = template;
        while let Some((before, after)) = rest.split_once("{{") {
            english.push_str(before);
            let Some((placeholder, after)) = after.split_once("}}") else {
                english.push_str("{{");
                rest = after;
                continue;
            };
            match (self.values.get(placeholder), count) {
                (Some(value), _) => english.push_str(&value.english()),
                (None, Some(count)) if placeholder == "count" => {
                    english.push_str(&ou_config::js::number_to_string(count));
                }
                (None, _) => english.push_str(&format!("{{{{{placeholder}}}}}")),
            }
            rest = after;
        }
        english.push_str(rest);
        english
    }
}

impl SentenceValue {
    pub fn term(word: impl Into<String>) -> Self {
        Self::Term {
            term: word.into(),
            in_sentence: false,
        }
    }

    pub fn term_in_sentence(word: impl Into<String>) -> Self {
        Self::Term {
            term: word.into(),
            in_sentence: true,
        }
    }

    pub fn time(at: DateTime<Utc>) -> Self {
        Self::Time {
            time: at.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
        }
    }

    /// The value as the English text of its sentence has it.
    pub fn english(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Term {
                term,
                in_sentence: false,
            } => term.trim().to_string(),
            Self::Term {
                term,
                in_sentence: true,
            } => term.trim().to_lowercase(),
            Self::Time { time } => DateTime::parse_from_rfc3339(time)
                .map(|at| at.with_timezone(&Utc))
                .map(|at| at.format("%b %-d, %Y, %H:%M UTC").to_string())
                .unwrap_or_default(),
            Self::Part(sentence) => sentence.english(),
        }
    }
}

impl From<String> for SentenceValue {
    fn from(text: String) -> Self {
        Self::Text(text)
    }
}

impl From<&str> for SentenceValue {
    fn from(text: &str) -> Self {
        Self::Text(text.to_string())
    }
}

impl From<EvaluationSentence> for SentenceValue {
    fn from(sentence: EvaluationSentence) -> Self {
        Self::Part(Box::new(sentence))
    }
}

/// What an evaluation says of a filter, a criteria or what it did.
#[derive(Debug, Clone, PartialEq)]
pub enum EvaluationText {
    /// Each reader has it in their own language.
    Sentence(EvaluationSentence),
    /// It is mostly what a server, a device or a script said, and stays in English.
    English(String),
}

impl EvaluationText {
    /// The text in English, and the sentence it was filled from when it was.
    pub fn into_parts(self) -> (String, Option<EvaluationSentence>) {
        match self {
            Self::Sentence(sentence) => (sentence.english(), Some(sentence)),
            Self::English(text) => (text, None),
        }
    }
}

/// In English, for a text that quotes it.
impl fmt::Display for EvaluationText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sentence(sentence) => f.write_str(&sentence.english()),
            Self::English(text) => f.write_str(text),
        }
    }
}

impl From<EvaluationSentence> for EvaluationText {
    fn from(sentence: EvaluationSentence) -> Self {
        Self::Sentence(sentence)
    }
}

impl From<String> for EvaluationText {
    fn from(text: String) -> Self {
        Self::English(text)
    }
}

impl From<&str> for EvaluationText {
    fn from(text: &str) -> Self {
        Self::English(text.to_string())
    }
}
