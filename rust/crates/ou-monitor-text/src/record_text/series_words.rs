//! What the records about one series say of it (Node's `SeriesContextEnricher`).
//!
//! A criteria opens a record for each disk, port, pod or host that meets it, all from one
//! template. So the title of each ends with the name of its own, and the description names it in
//! full, with the first commands to run about it. What the template says already is not said
//! again: a label is looked for by its value, which a placeholder may have placed there.

use super::first_commands::{first_commands, MetricRead};
use super::MAX_RECORD_TITLE_LENGTH;
use ou_config::js;
use ou_markdown::escape::WORD_JOINER;
use ou_markdown::series_labels::{
    display_labels_in_context, format_inline_labels, format_title_suffix, markdown_block,
    DisplaySeriesLabel,
};
use serde_json::{Map, Value};

/// The shortest value looked for by itself: "3" stands in many a title that does not name pool 3.
const SHORTEST_VALUE_LOOKED_FOR: usize = 4;

/// A series, as the records about it name it. One of a monitor that is not grouped has no labels,
/// and nothing is said of it.
#[derive(Debug, Clone, Default)]
pub struct SeriesWords {
    /// The most identifying first.
    labels: Vec<DisplaySeriesLabel>,
    /// All of them, for a description.
    resource: String,
    first_commands: String,
}

impl SeriesWords {
    /// `context` is what else is known of the series. `check` is what the monitor read: the first
    /// commands are about the metrics in it.
    pub fn new(
        monitor_type: &str,
        check: &Value,
        labels: Option<&Map<String, Value>>,
        context: Option<&Map<String, Value>>,
    ) -> Self {
        let first_commands = labels.map_or_else(String::new, |labels| {
            first_commands(monitor_type, labels, &metrics_read(check))
        });
        let labels = display_labels_in_context(labels, context);
        Self {
            resource: markdown_block(&labels),
            labels,
            first_commands,
        }
    }

    /// What a template can place of the series (`setSeriesRenderings`).
    pub fn renderings(&self) -> [(&'static str, String); 4] {
        [
            ("seriesResourceSuffix", format_title_suffix(&self.labels)),
            ("seriesResourceSummary", format_inline_labels(&self.labels)),
            ("seriesResourceBlock", self.resource.clone()),
            ("seriesDebugCommands", self.first_commands.clone()),
        ]
    }

    /// A record's title: the template's as rendered, and the labels it does not name yet.
    pub fn in_title(&self, rendered: &str) -> String {
        let is_said = |label: &DisplaySeriesLabel| {
            is_named(label, rendered)
                // A long value is cut where a title names it.
                || rendered.contains(&format_inline_labels(std::slice::from_ref(label)))
        };
        let left: Vec<DisplaySeriesLabel> = self
            .labels
            .iter()
            .filter(|label| !is_said(label))
            .cloned()
            .collect();
        // Not a unit more than a title keeps: with one, no record would open.
        let room = MAX_RECORD_TITLE_LENGTH.saturating_sub(js::utf16_len(rendered));
        let suffix = format_title_suffix(&left);
        format!("{rendered}{}", js::utf16_prefix(&suffix, room))
    }

    /// A record's description: the template's as rendered, then the series in full unless it names
    /// every label, and the first commands.
    pub fn in_description(&self, rendered: &str) -> String {
        if self.labels.is_empty() {
            return rendered.to_string();
        }
        // The marks that keep a placed value from being read as Markdown are not part of it.
        let read = rendered.replace(WORD_JOINER, "");
        let is_named = self.labels.iter().all(|label| is_named(label, &read));
        let resource = if is_named { "" } else { self.resource.as_str() };
        // An empty part is in every text.
        let added = [resource, self.first_commands.as_str()];
        let added = added.into_iter().filter(|part| !rendered.contains(part));
        let own = (!js::trim(rendered).is_empty()).then_some(rendered);
        let parts: Vec<&str> = own.into_iter().chain(added).collect();
        parts.join("\n\n")
    }
}

/// Whether `text` names a label: as this module writes it, or by its value as a word of its own.
/// A pod named "web" is not named by "website".
fn is_named(label: &DisplaySeriesLabel, text: &str) -> bool {
    let value = label.value.as_str();
    if text.contains(&format!("{}: {value}", label.name)) {
        return true;
    }
    if js::utf16_len(value) < SHORTEST_VALUE_LOOKED_FOR {
        return false;
    }
    let is_letter = |byte: Option<&u8>| byte.is_some_and(u8::is_ascii_alphanumeric);
    let bytes = text.as_bytes();
    text.char_indices().any(|(start, _)| {
        text[start..].starts_with(value)
            && !is_letter(start.checked_sub(1).and_then(|before| bytes.get(before)))
            && !is_letter(bytes.get(start + value.len()))
    })
}

/// What a check read, in the order of its queries (`SeriesDebugHints.getMetricsReadBy`).
fn metrics_read(check: &Value) -> Vec<MetricRead<'_>> {
    let queries = check.pointer("/metricViewConfig/queryConfigs");
    let queries = queries.and_then(Value::as_array).into_iter().flatten();
    let asked = queries.filter_map(|query| query.pointer("/metricQueryData/filterData"));
    asked
        .filter_map(|asked| {
            let metric = asked.get("metricName")?.as_str()?;
            (!metric.is_empty()).then(|| MetricRead {
                metric,
                attributes: asked.get("attributes").and_then(Value::as_object),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests;
