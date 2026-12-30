//! ICU's data of all languages, as `Scripts/I18n/MakeIntlData.js` copied it out of Node.js.
//!
//! Each topic is one compressed text with a line per language. It is read when it is first
//! needed and stays in memory; what a line holds is read for the languages in use.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use serde_json::{Map, Value as Json};

use crate::shared::shared;
use crate::value::Error;

/// What begins an entry that stands for another one of the same language.
const ALIAS: &str = "=>";

/// How many aliases may lead to one another.
const LONGEST_ALIAS_CHAIN: usize = 12;

/// The languages of a topic kept ready, those used last.
const LANGUAGES_KEPT: usize = 96;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Topic {
    Dates,
    Intervals,
    Numbers,
    Lists,
    Fields,
    Zones,
    Symbols,
    Currencies,
    Units,
    Regions,
    Languages,
    Likely,
}

const TOPICS: usize = 12;

impl Topic {
    fn compressed(self) -> &'static [u8] {
        match self {
            Topic::Dates => include_bytes!("../data/dates.br"),
            Topic::Intervals => include_bytes!("../data/intervals.br"),
            Topic::Numbers => include_bytes!("../data/numbers.br"),
            Topic::Lists => include_bytes!("../data/lists.br"),
            Topic::Fields => include_bytes!("../data/fields.br"),
            Topic::Zones => include_bytes!("../data/zones.br"),
            Topic::Symbols => include_bytes!("../data/symbols.br"),
            Topic::Currencies => include_bytes!("../data/currencies.br"),
            Topic::Units => include_bytes!("../data/units.br"),
            Topic::Regions => include_bytes!("../data/regions.br"),
            Topic::Languages => include_bytes!("../data/languages.br"),
            Topic::Likely => include_bytes!("../data/likely.br"),
        }
    }

    /// The topic's lines.
    fn lines(self) -> &'static Lines {
        static READ: [OnceLock<Lines>; TOPICS] = [const { OnceLock::new() }; TOPICS];
        static NONE: Lines = Lines {
            text: String::new(),
            lines: Vec::new(),
        };
        READ.get(self as usize).map_or(&NONE, |lines| {
            lines.get_or_init(|| Lines::new(inflate(self.compressed())))
        })
    }

    /// The content of the line `name`.
    pub(crate) fn line(self, name: &str) -> Option<&'static str> {
        self.lines().get(name)
    }
}

/// The text of compressed data. A test reads every file, so none is damaged.
pub(crate) fn inflate(mut compressed: &[u8]) -> String {
    let mut bytes = Vec::new();
    match brotli::BrotliDecompress(&mut compressed, &mut bytes) {
        Ok(()) => String::from_utf8(bytes).unwrap_or_default(),
        Err(_) => String::new(),
    }
}

/// A text of lines "name<tab>content", sorted by name.
struct Lines {
    text: String,
    /// Where each line begins, where its tab is, and where it ends.
    lines: Vec<(usize, usize, usize)>,
}

impl Lines {
    fn new(text: String) -> Lines {
        let mut lines = Vec::new();
        let mut start = 0;
        for line in text.split_inclusive('\n') {
            let end = start + line.len();
            if let Some(tab) = line.find('\t') {
                lines.push((start, start + tab, end - 1));
            }
            start = end;
        }
        Lines { text, lines }
    }

    fn get(&self, name: &str) -> Option<&str> {
        let at = self
            .lines
            .binary_search_by(|&(start, tab, _)| {
                self.text.get(start..tab).unwrap_or_default().cmp(name)
            })
            .ok()?;
        let &(_, tab, end) = self.lines.get(at)?;
        self.text.get(tab + 1..end)
    }
}

/// What a language says of a topic, itself and through the languages it falls back to.
#[derive(Debug, Clone)]
pub(crate) struct Bundles {
    /// Its own entries first, those of all languages ("root") last.
    chain: Vec<Arc<Json>>,
}

impl Bundles {
    /// The entries for `locale`, a name such as "en_GB".
    pub(crate) fn open(topic: Topic, locale: &str) -> Result<Bundles, Error> {
        let mut chain = Vec::new();
        for name in fallbacks(locale) {
            if let Some(entries) = entries_of(topic, &name) {
                chain.push(entries);
            }
        }
        if chain.is_empty() {
            return Err(Error::new("Internal error. Icu error."));
        }
        Ok(Bundles { chain })
    }

    /// The entry at `path` ("gregorian/eras/wide"), from the nearest language that has it.
    pub(crate) fn get(&self, path: &str) -> Option<&Json> {
        self.find(path, 0)
    }

    fn find(&self, path: &str, aliases: usize) -> Option<&Json> {
        if aliases > LONGEST_ALIAS_CHAIN {
            return None;
        }
        self.chain
            .iter()
            .find_map(|bundle| match walk(bundle, path) {
                Walk::Found(node) => Some(node),
                Walk::Alias(target) => self.find(&target, aliases + 1),
                Walk::Missing => None,
            })
    }

    pub(crate) fn text(&self, path: &str) -> Option<&str> {
        self.get(path).and_then(Json::as_str)
    }

    /// The texts of a list or of a table numbered from 0.
    pub(crate) fn texts(&self, path: &str) -> Vec<String> {
        match self.get(path) {
            Some(Json::Array(items)) => items.iter().map(text_of).collect(),
            _ => Vec::new(),
        }
    }

    /// The tables at `path`, the nearest language's first.
    pub(crate) fn tables(&self, path: &str) -> Vec<&Map<String, Json>> {
        let mut found = Vec::new();
        self.collect(path, 0, &mut found);
        found
    }

    fn collect<'a>(&'a self, path: &str, aliases: usize, found: &mut Vec<&'a Map<String, Json>>) {
        if aliases > LONGEST_ALIAS_CHAIN {
            return;
        }
        for bundle in &self.chain {
            match walk(bundle, path) {
                Walk::Found(Json::Object(table)) => found.push(table),
                Walk::Alias(target) => self.collect(&target, aliases + 1, found),
                Walk::Found(_) | Walk::Missing => {}
            }
        }
    }

    /// The text of the entry `key` of the table at `path`, from the nearest language that has it.
    pub(crate) fn entry(&self, path: &str, key: &str) -> Option<&str> {
        self.text(&format!("{path}/{key}"))
    }
}

/// A list's item: a text, or the first of a pair (a pattern and the digits it is written in).
pub(crate) fn text_of(item: &Json) -> String {
    match item {
        Json::String(text) => text.clone(),
        Json::Array(pair) => pair
            .first()
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_string(),
        _ => String::new(),
    }
}

enum Walk<'a> {
    Found(&'a Json),
    Alias(String),
    Missing,
}

fn walk<'a>(bundle: &'a Json, path: &str) -> Walk<'a> {
    let mut node = bundle;
    let mut rest = path;
    loop {
        if let Some(target) = node.as_str().and_then(|text| text.strip_prefix(ALIAS)) {
            // A calendar's entries stand under its name alone here.
            let target = target
                .strip_prefix("calendar/")
                .or_else(|| target.strip_prefix("NumberElements/"))
                .or_else(|| target.strip_prefix("listPattern/"))
                .or_else(|| target.strip_prefix("fields/"))
                .unwrap_or(target);
            return Walk::Alias(if rest.is_empty() {
                target.to_string()
            } else {
                format!("{target}/{rest}")
            });
        }
        if rest.is_empty() {
            return Walk::Found(node);
        }
        let (part, after) = rest.split_once('/').unwrap_or((rest, ""));
        let next = match node {
            Json::Object(table) => table.get(part),
            Json::Array(items) => part.parse::<usize>().ok().and_then(|at| items.get(at)),
            _ => None,
        };
        match next {
            Some(next) => node = next,
            None => return Walk::Missing,
        }
        rest = after;
    }
}

/// The names under which a language's entries are looked for: "en_AU", "en_001", "en", "root".
fn fallbacks(locale: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut at = locale.to_string();
    while !at.is_empty() && at != "root" && names.len() < LONGEST_ALIAS_CHAIN {
        if let Some(target) = shared().aliases.get(&at) {
            at.clone_from(target);
            continue;
        }
        let next = match shared().parents.get(&at) {
            Some(parent) => parent.clone(),
            None => at
                .rsplit_once('_')
                .map_or(String::new(), |(shorter, _)| shorter.to_string()),
        };
        names.push(std::mem::replace(&mut at, next));
    }
    names.push("root".to_string());
    names
}

type Kept = HashMap<(Topic, String), (u64, Option<Arc<Json>>)>;

fn entries_of(topic: Topic, name: &str) -> Option<Arc<Json>> {
    static KEPT: LazyLock<Mutex<(u64, Kept)>> = LazyLock::new(Mutex::default);

    let mut guard = match KEPT.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    let (clock, kept) = &mut *guard;
    *clock += 1;
    let key = (topic, name.to_string());
    if let Some((used, entries)) = kept.get_mut(&key) {
        *used = *clock;
        return entries.clone();
    }
    let entries = topic
        .line(name)
        .and_then(|line| serde_json::from_str(line).ok())
        .map(Arc::new);
    if kept.len() >= LANGUAGES_KEPT {
        let oldest = kept
            .iter()
            .min_by_key(|(_, (used, _))| *used)
            .map(|(key, _)| key.clone());
        if let Some(oldest) = oldest {
            kept.remove(&oldest);
        }
    }
    kept.insert(key, (*clock, entries.clone()));
    entries
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::Value;
    use crate::Formatter;

    const TOPICS_READ: [Topic; TOPICS] = [
        Topic::Dates,
        Topic::Intervals,
        Topic::Numbers,
        Topic::Lists,
        Topic::Fields,
        Topic::Zones,
        Topic::Symbols,
        Topic::Currencies,
        Topic::Units,
        Topic::Regions,
        Topic::Languages,
        Topic::Likely,
    ];

    #[test]
    fn every_line_of_every_topic_can_be_read() {
        for topic in TOPICS_READ {
            let Lines { text, lines } = topic.lines();
            assert!(lines.len() > 100, "{topic:?} has {} lines", lines.len());
            for &(start, tab, end) in lines {
                let (name, content) = (&text[start..tab], &text[tab + 1..end]);
                assert_eq!(topic.line(name), Some(content), "{topic:?} {name}");
                if topic != Topic::Likely {
                    let read = serde_json::from_str::<Json>(content);
                    assert!(read.is_ok(), "{topic:?} {name}: {read:?}");
                }
            }
        }
    }

    #[test]
    fn every_language_writes_a_date_and_a_number() {
        let Lines { text, lines } = Topic::Dates.lines();
        for &(start, tab, _) in lines {
            let name = &text[start..tab];
            if name == "root" {
                continue;
            }
            let tag = Value::text(name.replace('_', "-"));
            let long = Value::object(vec![("dateStyle", Value::text("full"))]);
            let price = Value::object(vec![
                ("style", Value::text("currency")),
                ("currency", Value::text("EUR")),
            ]);
            for (service, options) in [("DateTimeFormat", long), ("NumberFormat", price)] {
                let written = Formatter::new(service, &tag, &options)
                    .and_then(|formatter| formatter.call("format", &[Value::Number(1.77e12)]));
                assert!(
                    matches!(&written, Ok(Value::Text(text)) if !text.is_empty()),
                    "{service} in {name}: {written:?}"
                );
            }
        }
    }
}
