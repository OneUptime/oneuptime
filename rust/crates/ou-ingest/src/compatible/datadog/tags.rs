//! Datadog's tags, and where its telemetry comes from.

use crate::otlp_bridge::kv_str;
use ou_config::js;
use ou_telemetry::otlp_codec::KeyValue;
use ou_telemetry::unpacked::texts_bytes;
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

/// Where telemetry comes from: its service, host, environment and version, "" for what is not
/// said.
pub(in crate::compatible) type Origin = [String; 4];

pub(super) const ORIGIN_ATTRIBUTES: [&str; 4] = [
    "service.name",
    "host.name",
    "deployment.environment.name",
    "service.version",
];

pub(super) const SCOPE_NAME: &str = "datadog";

/// Tags: the values of each key, and the tags that have no key.
#[derive(Debug, Default)]
pub(super) struct Tags {
    keyed: BTreeMap<String, Vec<String>>,
    bare: Vec<String>,
}

impl Tags {
    /// Reads `key:value` tags, each parted at its first colon.
    pub(super) fn read<'a>(tags: impl IntoIterator<Item = &'a str>) -> Self {
        let mut read = Self::default();
        let mut seen = HashSet::new();
        for tag in tags {
            let tag = js::trim(tag);
            let pair = tag.split_once(':');
            let pair = pair.map(|(key, value)| (js::trim(key), js::trim(value)));
            let pair = pair.filter(|(key, _)| !key.is_empty());
            if tag.is_empty() || !seen.insert(pair.unwrap_or(("", tag))) {
                continue;
            }
            match pair {
                Some((key, value)) => {
                    let values = read.keyed.entry(key.to_string()).or_default();
                    values.push(value.to_string());
                }
                None => read.bare.push(tag.to_string()),
            }
        }
        read
    }

    /// The first value of a key that is not blank, "" for none.
    fn first(&self, key: &str) -> String {
        let mut values = self.keyed.get(key).into_iter().flatten();
        values
            .find(|value| !value.is_empty())
            .cloned()
            .unwrap_or_default()
    }

    /// Where telemetry with these tags comes from, when it says no service or host itself.
    pub(super) fn origin(&self, service: Option<String>, host: Option<String>) -> Origin {
        let or_tag = |said: Option<String>, key: &str| {
            said.filter(|said| !said.is_empty())
                .unwrap_or_else(|| self.first(key))
        };
        [
            or_tag(service, "service"),
            or_tag(host, "host"),
            self.first("env"),
            self.first("version"),
        ]
    }

    /// The attributes the tags become: a key with its values, and the tags without a key under
    /// `datadog.tags`.
    pub(super) fn attributes(&self) -> Vec<KeyValue> {
        let bare = (!self.bare.is_empty()).then(|| kv_str("datadog.tags", self.bare.join(",")));
        self.keyed
            .iter()
            .map(|(key, values)| kv_str(key, values.join(",")))
            .chain(bare)
            .collect()
    }
}

/// The tags a payload lists: an array's texts, or one text parted at its commas.
pub(super) fn listed_tags(value: Option<&Value>) -> Vec<&str> {
    match value {
        Some(Value::String(text)) => text.split(',').collect(),
        Some(Value::Array(tags)) => tags.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    }
}

/// What the tags of a payload take once each has its own text.
pub(super) fn tags_bytes(value: &Value) -> usize {
    texts_bytes(listed_tags(Some(value)))
}

/// A text without the white space around it, `None` when it is blank or no text.
pub(super) fn text_of(value: &Value) -> Option<String> {
    let text = js::trim(value.as_str()?);
    (!text.is_empty()).then(|| text.to_string())
}
