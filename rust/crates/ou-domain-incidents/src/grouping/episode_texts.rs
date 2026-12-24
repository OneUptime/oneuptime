//! What an episode that a grouping rule opens is called, and its description (#18518): by the
//! rule's templates and the first of its records. The engines ask here as they open one, and so
//! does the preview of who is told, which is matched against the same title.

use super::{GroupableRecord, EPISODE_TITLE_MAX_LENGTH};
use crate::state::EpisodeKind;
use ou_markdown::fit::fit_text_to_length;

/// The title of an episode that nothing gives a name.
const UNTITLED_EPISODE: &str = "Untitled Episode";

/// How much of a record's own title names its episode.
const OWN_TITLE_LENGTH: usize = 50;

/// The record an episode is named after: the first of those it opens with. What it has not is
/// empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NamedAfter<'a> {
    /// Whether it is an incident or an alert.
    pub kind: EpisodeKind,
    /// Its title.
    pub title: &'a str,
    /// Its description.
    pub description: &'a str,
    /// Whoever may see the episode reads its texts, and need not be allowed to see the record: of
    /// a private one they say only that it is private.
    pub is_private: bool,
    /// The name of its first monitor.
    pub monitor_name: &'a str,
    /// The name of its severity.
    pub severity_name: &'a str,
}

impl<'a> From<&'a GroupableRecord> for NamedAfter<'a> {
    fn from(record: &'a GroupableRecord) -> Self {
        Self {
            kind: record.kind,
            title: &record.title,
            description: record.description.as_deref().unwrap_or_default(),
            is_private: record.is_private,
            monitor_name: record.monitor_name.as_deref().unwrap_or_default(),
            severity_name: record.severity_name.as_deref().unwrap_or_default(),
        }
    }
}

/// What a grouping rule says of the episodes it opens.
#[derive(Debug, Clone, Copy, Default)]
pub struct EpisodeTemplates<'a> {
    /// The rule's name.
    pub rule_name: &'a str,
    /// Its **Episode Title Template**.
    pub title: Option<&'a str>,
    /// Its **Episode Description Template**.
    pub description: Option<&'a str>,
}

/// The texts of an episode as it opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpisodeTexts {
    /// Its title.
    pub title: String,
    /// Its description, if it has one.
    pub description: Option<String>,
    /// The template its title is written from again as records join and leave: only their count
    /// is left to fill in.
    pub title_template: Option<String>,
    /// The template its description is written from again.
    pub description_template: Option<String>,
}

impl EpisodeTexts {
    /// The texts of an episode that a rule opens with `count` records, `first` the first of them.
    ///
    /// Without a title template it is named after the monitor, or after the first 50 characters
    /// of the record's title, or, when the record is private, after the rule. Without a
    /// description template it has no description.
    pub fn of_new(templates: EpisodeTemplates<'_>, first: NamedAfter<'_>, count: usize) -> Self {
        let written = |template: Option<&str>| {
            let template = template
                .map(str::trim)
                .filter(|template| !template.is_empty())?;
            let prepared = EpisodeTemplateVariables::prepare_template(template, first);
            let text = EpisodeTemplateVariables::render_with_count(&prepared, first.kind, count);
            Some((prepared, text))
        };
        let (title_template, title) = match written(templates.title) {
            Some((template, title)) => (Some(template), title),
            None => (None, name_without_template(first, templates.rule_name)),
        };
        let title = if title.is_empty() {
            UNTITLED_EPISODE
        } else {
            title.as_str()
        };
        let (description_template, description) = written(templates.description).unzip();
        Self {
            title: EpisodeTemplateVariables::fit_episode_title(title),
            description: description.filter(|description| !description.is_empty()),
            title_template,
            description_template,
        }
    }
}

/// What an episode is called whose rule has no template for its title.
fn name_without_template(first: NamedAfter<'_>, rule_name: &str) -> String {
    if !first.monitor_name.is_empty() {
        first.monitor_name.to_string()
    } else if first.is_private {
        rule_name.to_string()
    } else {
        let start: String = first.title.chars().take(OWN_TITLE_LENGTH).collect();
        start.trim_end().to_string()
    }
}

/// The `{{variables}}` of a grouping rule's templates.
#[derive(Debug, Default)]
pub struct EpisodeTemplateVariables;

impl EpisodeTemplateVariables {
    /// The variables that are the first record's own: its title, its description and its severity.
    const fn of_first_record(kind: EpisodeKind) -> [&'static str; 3] {
        match kind {
            EpisodeKind::Incident => [
                "{{incidentTitle}}",
                "{{incidentDescription}}",
                "{{incidentSeverity}}",
            ],
            EpisodeKind::Alert => [
                "{{alertTitle}}",
                "{{alertDescription}}",
                "{{alertSeverity}}",
            ],
        }
    }

    /// The variable for how many records the episode holds.
    const fn count_placeholder(kind: EpisodeKind) -> &'static str {
        match kind {
            EpisodeKind::Incident => "{{incidentCount}}",
            EpisodeKind::Alert => "{{alertCount}}",
        }
    }

    /// What stands for the title and the description of a private record.
    const fn private_record(kind: EpisodeKind) -> &'static str {
        match kind {
            EpisodeKind::Incident => "Private incident",
            EpisodeKind::Alert => "Private alert",
        }
    }

    /// A rule's template with all that `first` has filled in, as written. The count stays to be
    /// filled in, and any other variable is left out.
    pub fn prepare_template(template: &str, first: NamedAfter<'_>) -> String {
        let (title, description) = if first.is_private {
            let private = Self::private_record(first.kind);
            (private, private)
        } else {
            (first.title, first.description)
        };
        let [title_variable, description_variable, severity_variable] =
            Self::of_first_record(first.kind);
        let filled = template
            .replace(title_variable, title)
            .replace(description_variable, description)
            .replace("{{monitorName}}", first.monitor_name)
            .replace(severity_variable, first.severity_name);
        let count = Self::count_placeholder(first.kind);
        filled
            .split(count)
            .map(clear_placeholders)
            .collect::<Vec<_>>()
            .join(count)
    }

    /// A prepared template for an episode that holds `count` records.
    pub fn render_with_count(prepared: &str, kind: EpisodeKind, count: usize) -> String {
        let filled = prepared.replace(Self::count_placeholder(kind), &count.to_string());
        clear_placeholders(&filled).trim().to_string()
    }

    /// `title` as an episode holds it: one that is too long is cut, and ends in "…".
    pub fn fit_episode_title(title: &str) -> String {
        fit_text_to_length(title, EPISODE_TITLE_MAX_LENGTH, "…")
    }
}

/// Leaves out every `{{...}}` of `text`: "{{", one or more characters none of which is a "}", and
/// "}}". Braces that enclose none stay as written.
fn clear_placeholders(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let run = after.find('}').unwrap_or(after.len());
        let tail = &after[run..];
        if run > 0 && tail.starts_with("}}") {
            rest = &tail[2..];
        } else {
            out.push_str(&rest[start..start + 2 + run]);
            rest = tail;
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG_TITLE: &str = "Checkout is slow and getting slower every minute of the day, really";

    fn first(kind: EpisodeKind) -> NamedAfter<'static> {
        NamedAfter {
            kind,
            title: LONG_TITLE,
            description: "p95 above 2s",
            is_private: false,
            monitor_name: "Checkout API",
            severity_name: "Minor",
        }
    }

    /// The title and the description of an episode of three.
    fn texts(
        title: Option<&str>,
        description: Option<&str>,
        first: NamedAfter<'_>,
    ) -> (String, Option<String>) {
        let templates = EpisodeTemplates {
            rule_name: "Checkout outages",
            title,
            description,
        };
        let texts = EpisodeTexts::of_new(templates, first, 3);
        (texts.title, texts.description)
    }

    #[test]
    fn an_episode_without_templates_is_named_after_its_first_record_s_monitor() {
        for kind in [EpisodeKind::Incident, EpisodeKind::Alert] {
            let first = first(kind);
            let unwatched = NamedAfter {
                monitor_name: "",
                ..first
            };
            let private = |first: NamedAfter<'static>| NamedAfter {
                is_private: true,
                ..first
            };
            let cases = [
                (first, "Checkout API"),
                (
                    unwatched,
                    "Checkout is slow and getting slower every minute o",
                ),
                (private(first), "Checkout API"),
                (private(unwatched), "Checkout outages"),
                (
                    NamedAfter {
                        title: "",
                        ..unwatched
                    },
                    "Untitled Episode",
                ),
            ];
            for (first, title) in cases {
                // A template of spaces is none.
                for template in [None, Some("  ")] {
                    assert_eq!(texts(template, template, first), (title.to_string(), None));
                }
            }
        }
    }

    #[test]
    fn a_template_is_filled_in_by_the_first_record_and_the_count() {
        let title = "{{monitorName}} ({{alertSeverity}}) x{{alertCount}}{{incidentSeverity}} ";
        let description = "{{alertTitle}}: {{alertDescription}} {{unknown}}";
        let alert = first(EpisodeKind::Alert);
        assert_eq!(
            texts(Some(title), Some(description), alert),
            (
                "Checkout API (Minor) x3".to_string(),
                Some(format!("{LONG_TITLE}: p95 above 2s"))
            )
        );
        let opened = EpisodeTexts::of_new(
            EpisodeTemplates {
                title: Some(title),
                ..EpisodeTemplates::default()
            },
            alert,
            1,
        );
        assert_eq!(opened.title, "Checkout API (Minor) x1");
        assert_eq!(
            opened.title_template.as_deref(),
            Some("Checkout API (Minor) x{{alertCount}}")
        );
        assert_eq!(opened.description_template, None);
        // A private record's own words are not the episode's; its monitor and severity are.
        let private = NamedAfter {
            is_private: true,
            ..alert
        };
        assert_eq!(
            texts(Some(title), Some(description), private),
            (
                "Checkout API (Minor) x3".to_string(),
                Some("Private alert: Private alert".to_string())
            )
        );
        // What a template comes to when the record has nothing for it.
        let bare = NamedAfter {
            monitor_name: "",
            severity_name: "",
            description: "",
            ..alert
        };
        assert_eq!(
            texts(
                Some("{{monitorName}} {{alertSeverity}}"),
                Some("{{alertDescription}}"),
                bare
            ),
            ("Untitled Episode".to_string(), None)
        );
    }

    #[test]
    fn a_title_longer_than_an_episode_holds_is_cut_and_ends_in_dots() {
        let long = "a".repeat(600);
        let first = NamedAfter {
            title: &long,
            ..first(EpisodeKind::Incident)
        };
        let (title, description) =
            texts(Some("{{incidentTitle}}"), Some("{{incidentTitle}}"), first);
        assert_eq!(title, format!("{}…", "a".repeat(499)));
        assert_eq!(description, Some(long.clone()));
    }

    #[test]
    fn a_variable_is_left_out_and_braces_that_enclose_none_stay_as_written() {
        for (text, cleared) in [
            ("a {{x}} b {{y z}}", "a  b "),
            ("{{a}b}} {{}} {{open", "{{a}b}} {{}} {{open"),
            ("{{a{{b}} c", " c"),
        ] {
            assert_eq!(clear_placeholders(text), cleared);
        }
    }
}
