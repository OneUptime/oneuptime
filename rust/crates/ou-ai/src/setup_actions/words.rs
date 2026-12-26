//! What an action's card says (Node's `Types/AI/AIActionWords`): each line a sentence - its
//! English template, which every Dashboard locale words, and what fills it - kept on the action
//! as `words`, and written in English for the action's own `title` and `description`, which the
//! model reads in a turn's history and the exports print.

use std::collections::BTreeMap;

use ou_notifications::email_words::with_meaning_key_as_its_word;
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
    /// A figure with decimals, written with at most two of them.
    Decimal(f64),
    /// A number, kept and drawn as it is: a port, a count of days.
    Number(f64),
    /// A share of a hundred, written the reader's way (`AIActionFigure` with `isPercent`).
    Percent(f64),
    /// Sentences listed as the reader's language lists them (`AIActionList`).
    List(Vec<Sentence>),
    /// A word the reader's language says its own way (`AIActionTerm`): "Untitled".
    Term(&'static str),
    /// A word the reader's language says in the middle of a sentence (`AIActionTerm` with
    /// `inSentence: true`): "phone call" inside a sentence, "Phone call" at its start, "SMS"
    /// and proper nouns kept as written.
    TermInSentence(&'static str),
    /// A moment (ISO 8601), which the Dashboard writes in the reader's language and time zone
    /// (`AIActionMoment`); in English it reads as it is.
    Moment(String),
    /// A page of the Dashboard by its place and name, each said in the reader's language.
    MenuPath(MenuPath),
}

/// Where the menus have a page (`AIActionMenuPath`): the menus' names, then its own.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MenuPath {
    /// The names, each a key of the Dashboard's texts.
    pub names: Vec<String>,
    /// What fills a name that is a template: another product's name.
    pub values: BTreeMap<String, String>,
    /// The same in English: `Project Settings > API Keys`.
    pub english: String,
}

impl MenuPath {
    /// The place and name that `names` say.
    pub fn of(names: &[&str]) -> Self {
        Self {
            names: names.iter().map(|name| (*name).to_owned()).collect(),
            values: BTreeMap::new(),
            english: names.join(" > "),
        }
    }

    fn to_json(&self) -> Value {
        match self.values.is_empty() {
            true => json!({ "menuPath": self.names }),
            false => json!({ "menuPath": self.names, "values": self.values }),
        }
    }
}

impl SentenceValue {
    /// As a sentence, a table's cell or a card's fact keeps it.
    pub fn to_json(&self) -> Value {
        match self {
            Self::Text(text) => json!(text),
            Self::Figure(figure) => json!({ "figure": figure }),
            Self::Decimal(figure) => json!({ "figure": number_value(*figure) }),
            Self::Number(number) => number_value(*number),
            Self::Percent(figure) => {
                json!({ "figure": number_value(*figure), "isPercent": true })
            }
            Self::List(items) => {
                json!({ "list": items.iter().map(Sentence::to_json).collect::<Vec<_>>() })
            }
            Self::Term(term) => json!({ "term": term }),
            Self::TermInSentence(term) => json!({ "term": term, "inSentence": true }),
            Self::Moment(moment) => json!({ "moment": moment }),
            Self::MenuPath(path) => path.to_json(),
        }
    }

    /// In English, as it stands in the middle of a sentence.
    pub fn english(&self) -> String {
        match self {
            Self::Text(text) | Self::Moment(text) => text.clone(),
            // As the Dashboard writes one in English, with no separator: words whose English is
            // not what is stored beside them are not said.
            Self::Figure(figure) => figure.to_string(),
            Self::Decimal(figure) => two_decimals(*figure),
            Self::Number(number) => super::monitor_records::js_number_text(*number),
            Self::Percent(figure) => format!("{}%", two_decimals(*figure)),
            // Listed with the language's own separator (`formatList`).
            Self::List(items) => items
                .iter()
                .map(Sentence::english)
                .collect::<Vec<_>>()
                .join(", "),
            // A key that names its meaning reads as its word: "Open (status)" is "Open".
            Self::Term(term) => with_meaning_key_as_its_word(term).to_string(),
            Self::TermInSentence(term) => english_in_sentence(with_meaning_key_as_its_word(term)),
            Self::MenuPath(path) => path.english.clone(),
        }
    }
}

/// A figure as English writes it, with two decimals at most.
fn two_decimals(figure: f64) -> String {
    super::monitor_records::js_number_text((figure * 100.0).round() / 100.0 + 0.0)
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
                .map(|(name, value)| ((*name).to_string(), value.to_json()))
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
            let placeholder = format!("{{{{{name}}}}}");
            let starts_sentence = template.starts_with(&placeholder) && ends_as_sentence(template);
            let mut written = value.english();
            if starts_sentence && matches!(value, SentenceValue::TermInSentence(_)) {
                written = english_label_term(&written);
            }
            text = text.replace(&placeholder, &written);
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

/// Proper nouns that keep their capital in the middle of an English sentence (`PROPER_NOUNS`).
const PROPER_NOUNS: &[&str] = &[
    "Alertmanager",
    "Alibaba",
    "Arista",
    "Aruba",
    "Azure",
    "Cambium",
    "Ceph",
    "Cisco",
    "Datadog",
    "Dell",
    "Discord",
    "Docker",
    "Fortinet",
    "Google",
    "Grafana",
    "Huawei",
    "Huntress",
    "Jira",
    "Juniper",
    "Kubernetes",
    "Linux",
    "Mattermost",
    "Meraki",
    "Microsoft",
    "Okta",
    "OpenTelemetry",
    "Opsgenie",
    "Podman",
    "Prometheus",
    "Proxmox",
    "OpenStack",
    "Slack",
    "Sophos",
    "Splunk",
    "Swarm",
    "Telegram",
    "Tencent",
    "Terraform",
    "Twilio",
    "Ubiquiti",
    "Vercel",
    "Windows",
    "Xen",
    "Zabbix",
];

/// Proper noun pairs whose second word keeps its capital after the first (`PROPER_NOUN_PAIRS`).
const PROPER_NOUN_PAIRS: &[(&str, &str)] = &[
    ("Alibaba", "Cloud"),
    ("Google", "Cloud"),
    ("Microsoft", "Teams"),
    ("Tencent", "Cloud"),
    ("Xen", "Orchestra"),
];

/// Names their makers write in lower case, which keep it at the start of a sentence too
/// (`LOWER_CASE_NAMES`).
const LOWER_CASE_NAMES: &[&str] = &[
    "containerd",
    "curl",
    "etcd",
    "gpt",
    "journald",
    "kubectl",
    "kubelet",
    "npm",
    "pnpm",
    "systemd",
];

fn keeps_its_case(part: &str) -> bool {
    let mut consecutive_upper = 0usize;
    let mut has_inner_upper = false;
    for (idx, ch) in part.chars().enumerate() {
        if ch.is_uppercase() {
            consecutive_upper += 1;
            if consecutive_upper >= 2 {
                return true;
            }
            if idx > 0 {
                has_inner_upper = true;
            }
        } else {
            consecutive_upper = 0;
        }
    }
    // "kubectl" of "kubectl's".
    let end = part
        .find(|c: char| !c.is_alphanumeric())
        .unwrap_or(part.len());
    let word = part.get(..end).unwrap_or(part);
    has_inner_upper || PROPER_NOUNS.contains(&part) || LOWER_CASE_NAMES.contains(&word)
}

/// An English term cased for the middle of a sentence (`toSentenceTerm`).
fn english_in_sentence(term: &str) -> String {
    let words: Vec<&str> = term.split_whitespace().collect();
    words
        .iter()
        .enumerate()
        .map(|(index, word)| {
            let previous = index.checked_sub(1).and_then(|i| words.get(i)).copied();
            word.split('-')
                .enumerate()
                .map(|(part_index, part)| {
                    let follows_pair = part_index == 0
                        && previous.is_some_and(|prev| PROPER_NOUN_PAIRS.contains(&(prev, part)));
                    if keeps_its_case(part) || follows_pair {
                        part.to_string()
                    } else {
                        part.to_lowercase()
                    }
                })
                .collect::<Vec<_>>()
                .join("-")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether a template ends as a sentence (`.`, `!`, `?`, `…`, `:`), matching `ENDS_AS_A_SENTENCE`
/// in Node's `Translator.ts` so a bare `"{{name}}"` item inside a list stays lower-cased.
fn ends_as_sentence(template: &str) -> bool {
    let trimmed = template.trim_end();
    trimmed.ends_with(['.', '!', '?', '…', ':'])
}

/// Raises a lower-case first letter at the start of a sentence (`toLabelTerm`).
fn english_label_term(text: &str) -> String {
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    if !first.is_lowercase() {
        return text.to_string();
    }
    let first_word = text.split([' ', '-']).next().unwrap_or_default();
    if keeps_its_case(first_word) {
        return text.to_string();
    }
    format!("{}{}", first.to_uppercase(), chars.as_str())
}

/// A word that fills a placeholder, which the reader's language says its own way
/// (`aiActionTerm`).
pub fn term(value: &'static str) -> SentenceValue {
    SentenceValue::Term(value)
}

/// A word that fills a placeholder in the middle of a sentence (`aiActionTerm(..., { inSentence: true })`).
pub fn term_in_sentence(value: &'static str) -> SentenceValue {
    SentenceValue::TermInSentence(value)
}

/// A name in a card's list, as written (`plainName`).
pub fn plain_name(name: &str) -> Sentence {
    Sentence::of("{{name}}", vec![("name", text(name))])
}

/// A name in a card's list, in quotes (`quotedName`).
pub fn quoted_name(name: &str) -> Sentence {
    Sentence::of("{{name}}", vec![("name", json_text(name))])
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

/// What an action does, as its card says it under the title (`AIActionEffects`): what changes,
/// what stops working and what it costs, and why it asks in every permission mode.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ActionEffects {
    /// What changes.
    pub changes: Vec<Sentence>,
    /// What stops working.
    pub stops_working: Vec<Sentence>,
    /// What it costs.
    pub costs: Vec<Sentence>,
    /// Why it asks in every mode, when it does.
    pub asks_because: Option<Sentence>,
}

impl ActionEffects {
    /// As the action keeps them; none when there is nothing to say.
    fn to_json(&self) -> Option<Value> {
        let mut effects = Map::new();
        for (name, sentences) in [
            ("changes", &self.changes),
            ("stopsWorking", &self.stops_working),
            ("costs", &self.costs),
        ] {
            if !sentences.is_empty() {
                effects.insert(name.to_string(), sentences_json(sentences));
            }
        }
        if let Some(asks_because) = &self.asks_because {
            effects.insert("asksBecause".to_string(), asks_because.to_json());
        }
        (!effects.is_empty()).then_some(Value::Object(effects))
    }

    /// In English, each under the name its part has on the card.
    fn english(&self) -> String {
        let named = |name: &str, sentences: &[Sentence]| {
            let said = english_lines(sentences);
            if said.is_empty() {
                said
            } else {
                format!("{name}: {said}")
            }
        };
        [
            english_lines(&self.changes),
            named("What stops working", &self.stops_working),
            named("What it costs", &self.costs),
            self.asks_because
                .as_ref()
                .map(Sentence::english)
                .unwrap_or_default(),
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
    }
}

fn sentences_json(sentences: &[Sentence]) -> Value {
    Value::Array(sentences.iter().map(Sentence::to_json).collect())
}

/// What an action's card says: its title, its line and the arguments those say in words
/// (`AIActionWords`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CardWords {
    /// The title.
    pub title: Option<Sentence>,
    /// The line under it.
    pub description: Vec<Sentence>,
    /// What it does; none for an action that does not say it, or could not work it out.
    pub effects: Option<ActionEffects>,
    /// The arguments the title names by name, which the card's line of arguments leaves out.
    pub named_arguments: Vec<String>,
    /// The arguments the line or the effects say in words, which the card's line of arguments
    /// leaves out.
    pub described_arguments: Vec<String>,
}

impl CardWords {
    /// `words` as the action keeps them, when there is a title.
    pub fn to_json(&self) -> Option<Value> {
        let title = self.title.as_ref()?;
        let mut words = Map::new();
        words.insert("title".to_string(), title.to_json());
        let effects = self.effects.as_ref().and_then(ActionEffects::to_json);
        if !self.described_arguments.is_empty()
            && (effects.is_some() || !self.description.is_empty())
        {
            words.insert(
                "describedArguments".to_string(),
                json!(self.described_arguments),
            );
        }
        if !self.description.is_empty() {
            words.insert("description".to_string(), sentences_json(&self.description));
        }
        if let Some(effects) = effects {
            words.insert("effects".to_string(), effects);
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
        let mut description = english_lines(&self.description);
        let effects = self.effects.as_ref().map(ActionEffects::english);
        if let Some(effects) = effects.filter(|effects| !effects.is_empty()) {
            if !description.is_empty() {
                description.push(' ');
            }
            description.push_str(&effects);
        }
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
            "A status change needs 2 of 1200 connected probes to agree."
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

    #[test]
    fn a_moment_is_kept_for_the_reader_to_write() {
        let until = "2027-03-24T00:00:00.000Z";
        let sentence = Sentence::of(
            "Accept the risk of {{issue}} until {{until}}",
            vec![
                ("issue", json_text("Public bucket")),
                ("until", SentenceValue::Moment(until.to_string())),
            ],
        );
        assert_eq!(
            sentence.to_json()["values"]["until"],
            json!({ "moment": until })
        );
        assert_eq!(
            sentence.english(),
            "Accept the risk of \"Public bucket\" until 2027-03-24T00:00:00.000Z"
        );
    }

    #[test]
    fn a_card_says_what_changes_what_stops_what_it_costs_and_why_it_asks() {
        let words = CardWords {
            title: Some(Sentence::plain("Turn on versioning")),
            effects: Some(ActionEffects {
                changes: vec![
                    Sentence::plain("It keeps versions."),
                    Sentence::plain("Now."),
                ],
                stops_working: vec![Sentence::plain("Nothing.")],
                costs: vec![Sentence::plain("Storage.")],
                asks_because: Some(Sentence::plain("Asks first.")),
            }),
            described_arguments: vec!["action".to_string()],
            ..CardWords::default()
        };
        assert_eq!(
            words.to_json(),
            Some(json!({
                "title": { "template": "Turn on versioning" },
                "effects": {
                    "changes": [{ "template": "It keeps versions." }, { "template": "Now." }],
                    "stopsWorking": [{ "template": "Nothing." }],
                    "costs": [{ "template": "Storage." }],
                    "asksBecause": { "template": "Asks first." }
                },
                "describedArguments": ["action"]
            }))
        );
        assert_eq!(
            words.english("").1.as_deref(),
            Some("It keeps versions. Now. What stops working: Nothing. What it costs: Storage. Asks first.")
        );

        // The Dashboard takes no empty part.
        let silent = CardWords {
            title: Some(Sentence::plain("Turn on versioning")),
            effects: Some(ActionEffects::default()),
            described_arguments: vec!["action".to_string()],
            ..CardWords::default()
        };
        assert_eq!(
            silent.to_json(),
            Some(json!({ "title": { "template": "Turn on versioning" } }))
        );
        assert_eq!(silent.english("").1, None);
    }

    #[test]
    fn term_in_sentence_preserves_acronyms_proper_nouns_and_sentence_start() {
        let mid = Sentence::of(
            "Turn on {{channel}} notifications.",
            vec![("channel", term_in_sentence("Phone call"))],
        );
        assert_eq!(
            mid.to_json()["values"]["channel"],
            json!({ "term": "Phone call", "inSentence": true })
        );
        assert_eq!(mid.english(), "Turn on phone call notifications.");

        let start = Sentence::of(
            "{{channel}} notifications turned on.",
            vec![("channel", term_in_sentence("Phone call"))],
        );
        assert_eq!(start.english(), "Phone call notifications turned on.");

        let proper = Sentence::of(
            "At once: {{methods}}.",
            vec![(
                "methods",
                list(vec![
                    Sentence::of("{{name}}", vec![("name", term_in_sentence("SMS"))]),
                    Sentence::of(
                        "{{name}}",
                        vec![("name", term_in_sentence("Microsoft Teams"))],
                    ),
                    Sentence::of("{{name}}", vec![("name", term_in_sentence("WhatsApp"))]),
                    Sentence::of(
                        "{{name}}",
                        vec![("name", term_in_sentence("Push notification"))],
                    ),
                ]),
            )],
        );
        assert_eq!(
            proper.english(),
            "At once: SMS, Microsoft Teams, WhatsApp, push notification."
        );
    }
}
