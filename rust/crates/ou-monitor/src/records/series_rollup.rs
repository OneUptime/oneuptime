//! The words of the one record that stands for many series (Node's `MonitorSeriesRollup`,
//! #12327).
//!
//! A grouped monitor - by pod, host, interface - opens an incident or an alert for each series
//! that meets a criteria. A node or a zone that goes down makes thousands of series meet it at
//! once, and each record would page, post to chat and tell its owners. So each template opens a
//! record for the first [`MAX_SERIES_RECORDS_PER_EVALUATION`] of them, and one more for all the
//! others: its title says how many they are, and its description names them. When nothing the
//! monitor watches sends data any more, one record stands for all of them.

use super::series_pass::{fingerprint_of_a_series, SeriesToOpen};
use super::*;
use ou_config::js;
use ou_markdown::escape::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_markdown::series_labels::{
    build_inline_summary, display_labels_in_context, format_inline_labels,
};

/// How many records each template of a criteria opens for series in one evaluation.
pub(super) const MAX_SERIES_RECORDS_PER_EVALUATION: usize = 50;

/// How many of the series it stands for a record's description names.
const ROLLED_UP_SERIES_NAMED: usize = 100;

/// What stands between a title and the number of series its record stands for.
const TITLE_SEPARATOR: &str = " - ";

/// What the fingerprint of a record that stands for many series starts with; the fingerprint of
/// no series does.
const ROLLUP_FINGERPRINT_PREFIX: &str = "series-rollup:";

/// What a template can place of a series beside its labels, other than the end of a title
/// (`seriesResourceSuffix`): none of it has anything to say for many series.
const SERIES_RENDERINGS: [&str; 5] = [
    "seriesResourceSummary",
    "seriesResourceBlock",
    "seriesDebugCommands",
    "seriesLabels",
    "seriesContext",
];

/// A fingerprint for one more record that stands for many series.
pub(super) fn new_rollup_fingerprint() -> String {
    format!("{ROLLUP_FINGERPRINT_PREFIX}{}", Uuid::new_v4())
}

/// The record of a kind that stands for `series`, in their order.
#[derive(Debug, Clone, Copy)]
pub(super) struct SeriesRollup<'a> {
    pub(super) kind: RecordKind,
    pub(super) series: &'a [SeriesToOpen<'a>],
    /// Whether they are all the monitor watches, and silent; the ones past the limit if not.
    pub(super) are_all_silent: bool,
}

impl SeriesRollup<'_> {
    /// Its title: the template's as `rendered` for the whole monitor, and how many series it
    /// stands for. A template that names what one series has gives way to `names`, the criteria's
    /// and then the monitor's: that is what all of the series have in common.
    pub(super) fn title(&self, template: &str, rendered: &str, names: [Option<&str>; 2]) -> String {
        let count = self.how_many();
        let base = if names_a_series(template, rendered) {
            let mut names = names.into_iter().flatten().map(js_trim);
            names
                .find(|name| !name.is_empty())
                .map_or_else(|| without_placeholders(rendered), str::to_string)
        } else {
            rendered.to_string()
        };
        if js_trim(&base).is_empty() {
            return count;
        }
        let room = MAX_RECORD_TITLE_LENGTH - TITLE_SEPARATOR.len() - count.len();
        format!("{}{TITLE_SEPARATOR}{count}", cut_to(&base, room))
    }

    /// Its description: the template's as `rendered` for the whole monitor, then how many series
    /// there are, why they share a record, and their names. A template that names a series is not
    /// said of the monitor: it follows the names, as `of_the_first` renders it for the first one.
    pub(super) fn description(
        &self,
        template: &str,
        rendered: &str,
        of_the_first: impl FnOnce() -> String,
    ) -> String {
        let names = self.names_and_why();
        let parts = if names_a_series(template, rendered) {
            [names, self.under_the_first(&of_the_first())]
        } else {
            [rendered.to_string(), names]
        };
        parts
            .into_iter()
            .filter(|part| !js_trim(part).is_empty())
            .collect::<Vec<String>>()
            .join("\n\n")
    }

    /// Its remediation notes: the template's as `rendered` for the whole monitor, or as
    /// `of_the_first` renders them for the first series when they name one.
    pub(super) fn notes(
        &self,
        template: &str,
        rendered: &str,
        of_the_first: impl FnOnce() -> String,
    ) -> String {
        if names_a_series(template, rendered) {
            self.under_the_first(&of_the_first())
        } else {
            rendered.to_string()
        }
    }

    /// Why it opened: how many series met the criteria, and the first of them with its own
    /// reason, or the evaluation's when it has none.
    pub(super) fn root_cause(&self, of_the_evaluation: &str) -> String {
        let because = if self.are_all_silent {
            "Nothing this monitor watches sent any data: "
        } else {
            ""
        };
        let heading = format!("{because}{} met this criteria.", self.how_many());
        match self.series.first() {
            Some(first) if !first.root_cause.is_empty() => {
                let name = name_of_series(first.labels, first.context);
                let name = if name.is_empty() {
                    String::new()
                } else {
                    format!(", {}", as_text(&name).as_str())
                };
                let root_cause = first.root_cause;
                format!("{heading} The first of them{name}:\n\n{root_cause}")
            }
            _ if of_the_evaluation.is_empty() => heading,
            _ => format!("{heading}\n\n{of_the_evaluation}"),
        }
    }

    /// How many series it stands for, in words.
    fn how_many(&self) -> String {
        let more = if self.are_all_silent { "" } else { "more " };
        format!("{} {more}series", self.series.len())
    }

    /// How many series it stands for and why, and the first [`ROLLED_UP_SERIES_NAMED`] by name.
    fn names_and_why(&self) -> String {
        let count = self.series.len();
        let how_many = self.how_many();
        let limit = MAX_SERIES_RECORDS_PER_EVALUATION;
        let record = self.kind.noun();
        let why = if self.are_all_silent {
            format!(
                "Nothing this monitor watches sent any data in the window of this check. This \
                 {record} stands for all {count} series, instead of one {record} for each, and \
                 resolves once none of them meets the criteria any more."
            )
        } else {
            format!(
                "An evaluation opens at most {limit} {record}s of this criteria at once, one for \
                 each series that meets it. This {record} stands for the {count} more series that \
                 met it, and resolves once none of them meets it any more."
            )
        };
        let named = self.series.iter().take(ROLLED_UP_SERIES_NAMED);
        let mut names: Vec<MarkdownText> = named.map(named_in_markdown).collect();
        if count > names.len() {
            let others = format!("and {} more", count - names.len());
            names.push(FeedMarkdown::as_markdown(&others));
        }
        let names: Vec<MarkdownArg<'_>> = names.iter().map(MarkdownArg::Markdown).collect();
        let names = FeedMarkdown::bullet_list(&names, None);
        format!("**{how_many}**\n\n{why}\n\n{}", names.as_str())
    }

    /// `text`, rendered for the first of the series, under a line that says which one that is.
    fn under_the_first(&self, text: &str) -> String {
        match self.series.first() {
            Some(first) if !js_trim(text).is_empty() => {
                let name = named_in_markdown(first);
                format!("The first of them, {}:\n\n{text}", name.as_str())
            }
            _ => String::new(),
        }
    }
}

/// Whether a template, rendered for the record that stands for many series, would say what only
/// one series has: a label of one is left there as written, braces and all, and what places a
/// series' name leaves the words around it without their subject.
fn names_a_series(template: &str, rendered: &str) -> bool {
    if template.is_empty() {
        return false;
    }
    let is_of_a_series = |inner: &str| {
        inner
            .split(|ch| js::is_whitespace(ch) || matches!(ch, '.' | '#' | '/'))
            .any(|word| SERIES_RENDERINGS.contains(&word))
    };
    !placeholders(rendered).is_empty()
        || placeholders(template)
            .iter()
            .any(|placeholder| is_of_a_series(placeholder.inner))
}

/// A `{{...}}` of a text.
struct Placeholder<'a> {
    start: usize,
    end: usize,
    inner: &'a str,
}

/// Each `{{...}}` that is closed on its own line, in order.
fn placeholders(text: &str) -> Vec<Placeholder<'_>> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(offset) = text[from..].find("{{") {
        let start = from + offset;
        let after = start + 2;
        let line = text[after..]
            .split(['\n', '\r', '\u{2028}', '\u{2029}'])
            .next()
            .unwrap_or_default();
        let Some(length) = line.find("}}") else {
            from = after + line.len();
            continue;
        };
        let end = after + length + 2;
        found.push(Placeholder {
            start,
            end,
            inner: &line[..length],
        });
        from = end;
    }
    found
}

/// A text without the placeholders left in it, on one line.
fn without_placeholders(text: &str) -> String {
    let mut words = String::new();
    let mut from = 0;
    for placeholder in placeholders(text) {
        words.push_str(&text[from..placeholder.start]);
        words.push(' ');
        from = placeholder.end;
    }
    words.push_str(&text[from..]);
    words
        .split(js::is_whitespace)
        .filter(|word| !word.is_empty())
        .collect::<Vec<&str>>()
        .join(" ")
}

/// A title in `room` UTF-16 units, ending in `...` when it had to be cut.
fn cut_to(title: &str, room: usize) -> String {
    if js::utf16_len(title) <= room {
        return title.to_string();
    }
    format!("{}...", js::utf16_prefix(title, room.saturating_sub(3)))
}

/// A series as a person knows it: the labels it is grouped by and what else is known of it, the
/// most telling first (`SeriesLabelDisplay.buildInlineSummary` with a context). Empty for one
/// that has neither.
pub(crate) fn name_of_series(
    labels: Option<&Map<String, Value>>,
    context: Option<&Map<String, Value>>,
) -> String {
    format_inline_labels(&display_labels_in_context(labels, context))
}

/// Text from outside, as it reads in Markdown.
fn as_text(text: &str) -> MarkdownText {
    FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(text)])
}

/// Why a record is resolved whose series, or none of the many it stood for, meets the criteria that
/// opened it any more (`PerSeriesResolutionRootCause`). It names the one that recovered: others of
/// its monitor may still be breaching.
pub(super) fn resolved_root_cause(record: &OpenRecord, criteria_name: Option<&str>) -> String {
    let quoted = |before: &str, text: &str| {
        FeedMarkdown::template(&[before, "\""], &[MarkdownArg::Text(text)]).into_string()
    };
    let criteria = criteria_name.map_or_else(
        || "the criteria that raised it".to_string(),
        |name| quoted("criteria \"", name),
    );
    let stood_for = record.rolled_up_fingerprints.len();
    if stood_for > 0 {
        return format!(
            "None of the {stood_for} series it stood for satisfies {criteria} any more."
        );
    }
    let name = build_inline_summary(record.series_labels.as_ref());
    let series = if fingerprint_of_a_series(record.series_fingerprint.as_deref()).is_none() {
        "The monitor".to_string()
    } else if name.is_empty() {
        "This series".to_string()
    } else {
        quoted("Series \"", &name)
    };
    format!("{series} no longer satisfies {criteria}.")
}

/// The name of a series in Markdown, its fingerprint when it has none.
fn named_in_markdown(series: &SeriesToOpen<'_>) -> MarkdownText {
    let name = name_of_series(series.labels, series.context);
    if name.is_empty() {
        FeedMarkdown::code(series.fingerprint.unwrap_or_default())
    } else {
        as_text(&name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grouping::compute_series_fingerprint;
    use ou_markdown::description_for_visitors;
    use std::error::Error;

    /// What Node's `MonitorSeriesRollup` and `PerSeriesResolutionRootCause` write of the same
    /// series and templates.
    const NODE_ROLLUPS: &str = include_str!("../../tests/fixtures/node_series_rollups.json");

    /// What Node writes of one series: here, why its record is resolved.
    const NODE_SERIES_WORDS: &str =
        include_str!("../../../ou-monitor-text/tests/fixtures/node_series_words.json");

    struct Series {
        fingerprint: String,
        labels: Map<String, Value>,
        context: Option<Map<String, Value>>,
        root_cause: String,
    }

    impl Series {
        /// One the fixture writes out.
        fn written(series: &Value) -> Self {
            let text = |key: &str| series[key].as_str().unwrap_or_default().to_string();
            Self {
                fingerprint: text("fingerprint"),
                labels: series["labels"].as_object().cloned().unwrap_or_default(),
                context: series["context"].as_object().cloned(),
                root_cause: text("rootCause"),
            }
        }

        fn pod(number: u64) -> Self {
            Self::written(&json!({
                "fingerprint": format!("fp-{number}"),
                "labels": { "resource.k8s.pod.name": format!("checkout-{number}") },
                "rootCause": format!("checkout-{number} restarted 4 times"),
            }))
        }

        fn container(number: u64) -> Self {
            Self::written(&json!({
                "fingerprint": format!("fleet-{number}"),
                "labels": {
                    "resource.host.name": format!("docker-host-{number:04}.prod.fleet.internal"),
                    "resource.container.name": format!("redis-cache-{number}"),
                },
            }))
        }

        /// The series of a case: each written out, or so many pods or containers.
        fn of(case: &Value) -> Vec<Self> {
            let many = |key: &str| 0..case["series"][key].as_u64().unwrap_or_default();
            let written = items(case.get("series")).iter().map(Self::written);
            written
                .chain(many("pods").map(Self::pod))
                .chain(many("containers").map(Self::container))
                .collect()
        }

        fn to_open(&self) -> SeriesToOpen<'_> {
            let fingerprint = Some(self.fingerprint.as_str());
            let context = self.context.as_ref();
            SeriesToOpen::new(fingerprint, Some(&self.labels), context, &self.root_cause)
        }
    }

    #[test]
    fn the_record_of_many_series_reads_as_node_writes_it() -> Result<(), Box<dyn Error>> {
        let cases: Vec<Value> = serde_json::from_str(NODE_ROLLUPS)?;
        assert_eq!(cases.len(), 28);
        for case in &cases {
            let of_case = &case["name"];
            let series = Series::of(case);
            let series: Vec<SeriesToOpen<'_>> = series.iter().map(Series::to_open).collect();
            let kind = if case["kind"] == "alert" {
                RecordKind::Alert
            } else {
                RecordKind::Incident
            };
            let rollup = SeriesRollup {
                kind,
                series: &series,
                are_all_silent: false,
            };
            let text = |part: &str, key: &str| case[part][key].as_str().unwrap_or_default();
            let node = |part: &str| text("node", part);

            let names = [case["criteriaName"].as_str(), case["monitorName"].as_str()];
            let title = rollup.title(text("title", "template"), text("title", "rendered"), names);
            assert_eq!(title, node("title"), "the title of {of_case}");
            assert!(js::utf16_len(&title) <= MAX_RECORD_TITLE_LENGTH);

            let of_the_first = |part: &'static str| move || text(part, "ofTheFirst").to_string();
            let description = rollup.description(
                text("description", "template"),
                text("description", "rendered"),
                of_the_first("description"),
            );
            let expected = node("description");
            assert_eq!(description, expected, "the description of {of_case}");
            // A visitor of a status page reads what the template says, not the names.
            let own = if names_a_series(
                text("description", "template"),
                text("description", "rendered"),
            ) {
                text("description", "ofTheFirst")
            } else {
                text("description", "rendered")
            };
            let shown = description_for_visitors(Some(&description));
            let (shown, own) = (shown.trim_end(), own.trim_end());
            assert_eq!(shown, own, "what visitors read of {of_case}");
            let notes = rollup.notes(
                text("notes", "template"),
                text("notes", "rendered"),
                of_the_first("notes"),
            );
            assert_eq!(notes, node("notes"), "the notes of {of_case}");

            let of_the_evaluation = case["rootCause"].as_str().unwrap_or_default();
            let root_cause = rollup.root_cause(of_the_evaluation);
            assert_eq!(root_cause, node("rootCause"), "why {of_case} opened");
            let name = names[0].map(js_trim).filter(|name| !name.is_empty());
            let record = OpenRecord {
                rolled_up_fingerprints: vec!["fp".to_string(); series.len()],
                ..open_record(Some("series-rollup:1"), None)
            };
            let resolved = resolved_root_cause(&record, name);
            assert_eq!(resolved, node("resolved"), "why {of_case} is resolved");
        }
        Ok(())
    }

    fn open_record(fingerprint: Option<&str>, labels: Option<&Value>) -> OpenRecord {
        OpenRecord {
            id: Uuid::nil(),
            created_criteria_id: None,
            created_template_id: None,
            series_fingerprint: fingerprint.map(str::to_string),
            series_labels: labels.and_then(Value::as_object).cloned(),
            rolled_up_fingerprints: Vec::new(),
        }
    }

    #[test]
    fn a_resolved_record_says_which_series_recovered_as_node_says_it() -> Result<(), Box<dyn Error>>
    {
        let cases: Value = serde_json::from_str(NODE_SERIES_WORDS)?;
        let cases = items(cases.get("resolved"));
        assert_eq!(cases.len(), 8);
        for case in cases {
            let record = open_record(case["fingerprint"].as_str(), case.get("labels"));
            let resolved = resolved_root_cause(&record, case["criteriaName"].as_str());
            assert_eq!(Some(resolved.as_str()), case["node"].as_str(), "{case}");
        }
        Ok(())
    }

    /// They are no more series than others that have records of their own: there are no others.
    #[test]
    fn the_record_of_a_silent_fleet_says_that_nothing_arrives() {
        let pods: Vec<Series> = (1..=2).map(Series::pod).collect();
        let series: Vec<SeriesToOpen<'_>> = pods.iter().map(Series::to_open).collect();
        let rollup = SeriesRollup {
            kind: RecordKind::Alert,
            series: &series,
            are_all_silent: true,
        };
        let template = "{{resource.k8s.pod.name}} is silent";
        let names = [Some("Pod Stopped Reporting"), Some("Fleet")];
        assert_eq!(
            rollup.title(template, template, names),
            "Pod Stopped Reporting - 2 series"
        );
        assert_eq!(
            rollup.description("", "", String::new),
            "**2 series**\n\n\
             Nothing this monitor watches sent any data in the window of this check. This alert \
             stands for all 2 series, instead of one alert for each, and resolves once none of \
             them meets the criteria any more.\n\n\
             - Pod: checkout-1\n- Pod: checkout-2"
        );
        let description = rollup.description("Pods are silent.", "Pods are silent.", String::new);
        let shown = description_for_visitors(Some(&description));
        assert_eq!(shown, "Pods are silent.");
        assert_eq!(
            rollup.root_cause(""),
            "Nothing this monitor watches sent any data: 2 series met this criteria. The first of \
             them, Pod: checkout-1:\n\ncheckout-1 restarted 4 times"
        );
    }

    #[test]
    fn a_record_of_many_series_has_a_fingerprint_no_series_has() {
        let one = new_rollup_fingerprint();
        assert!(one.starts_with(ROLLUP_FINGERPRINT_PREFIX));
        assert_ne!(one, new_rollup_fingerprint());
        let labels = Map::from_iter([("host".to_string(), json!("series-rollup:1"))]);
        assert!(!compute_series_fingerprint(&labels).starts_with(ROLLUP_FINGERPRINT_PREFIX));
    }
}
