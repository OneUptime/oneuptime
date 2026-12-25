//! What an SLO's feed says people do to it (the lifecycle half of Node's `SloFeedMarkdown`): that
//! it was made, changed, switched off or on, archived or restored, which monitors somebody added
//! to it or took off, and each change of its burn rate rules.
//!
//! What changed is found by comparing a row before a write with the row after it, by what a
//! reader would see: a form sends every field it shows, and a list in another order is the same
//! list. Every value is placed as text, as in [`crate::slo_feed`].

use crate::slo_feed::{
    format_slo_feed_minutes, format_slo_feed_number, format_slo_feed_percent, pluralize, text,
    SloFeedMarkdownParts,
};
use ou_config::js;
use ou_database_agent::js::locale_compare;
use ou_db_pg::{relation_id, PgRow, UpdateBy};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::{member_name, BLUE_500, GRAY_500, GREEN_500, RED_500, YELLOW_500};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;

/// `Orange500`.
const ORANGE_500: &str = "#f97316";

/// How many characters of a text, and of a name among others, a line writes.
const TEXT_LENGTH: usize = 160;
const NAME_LENGTH: usize = 80;

/// How many names one value lists, how many monitors a line names, and how many its details do.
const LISTED_NAMES: usize = 10;
const NAMED_MONITORS: usize = 3;
const LISTED_MONITORS: usize = 50;

/// How a column's values are compared and written (`SloFeedValueKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Short text.
    Text,
    /// Text of any length: a line names its column alone, and the details quote its beginning.
    LongText,
    /// Text that can be pages long: that it changed is all that is said.
    Pages,
    Percent,
    Days,
    Minutes,
    Milliseconds,
    /// A burn rate: `14.4x`.
    Times,
    Count,
    Boolean,
    /// Other records, by their names.
    Records,
    /// People.
    People,
    /// Another record's id, the record itself under this name.
    Record(&'static str),
    /// What a Metric SLO counts.
    Metric,
}

/// A column whose changes the feed tells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Column {
    name: &'static str,
    title: &'static str,
    kind: Kind,
    /// What is written where there is no value.
    unset: &'static str,
}

const fn column(name: &'static str, title: &'static str, kind: Kind) -> Column {
    column_or(name, title, kind, "_not set_")
}

const fn column_or(
    name: &'static str,
    title: &'static str,
    kind: Kind,
    unset: &'static str,
) -> Column {
    Column {
        name,
        title,
        kind,
        unset,
    }
}

/// The columns of an SLO whose change is told in one line, "was updated". The evaluation writes
/// others of the row all the time, so they are named one by one.
pub(crate) const SLO_COLUMNS: [Column; 15] = [
    column("name", "Name", Kind::Text),
    column("description", "Description", Kind::LongText),
    column("labels", "Labels", Kind::Records),
    column("targetPercentage", "Target", Kind::Percent),
    column("windowType", "Compliance window", Kind::Text),
    column("windowDays", "Rolling window length", Kind::Days),
    column_or("timezone", "Timezone", Kind::Text, "UTC (default)"),
    column_or(
        "atRiskThresholdPercentage",
        "At-risk threshold",
        Kind::Percent,
        "_default_",
    ),
    column("multiMonitorMode", "Multi-monitor mode", Kind::Text),
    column(
        "downtimeMonitorStatuses",
        "Downtime monitor statuses",
        Kind::Records,
    ),
    column("sliType", "SLI type", Kind::Text),
    column("services", "Services", Kind::Records),
    column(
        "latencyThresholdInMilliseconds",
        "Latency threshold",
        Kind::Milliseconds,
    ),
    column_or(
        "requestFilter",
        "Request filter",
        Kind::LongText,
        "every request",
    ),
    column("metricQueryConfig", "Metric", Kind::Metric),
];

/// The columns of an SLO that have lines of their own.
pub(crate) const SLO_ENABLED: Column = column("isEnabled", "Enabled", Kind::Boolean);
pub(crate) const SLO_ARCHIVED: Column = column("isArchived", "Archived", Kind::Boolean);
pub(crate) const SLO_MONITORS: Column = column("monitors", "Monitors", Kind::Records);

/// The columns of a burn rate rule whose change is told. The evaluation writes others.
pub(crate) const RULE_COLUMNS: [Column; 30] = [
    column("name", "Name", Kind::Text),
    column("isEnabled", "Enabled", Kind::Boolean),
    column("burnRateThreshold", "Burn rate threshold", Kind::Times),
    column("longWindowInMinutes", "Long window", Kind::Minutes),
    column("shortWindowInMinutes", "Short window", Kind::Minutes),
    column_or(
        "refireSuppressionMinutes",
        "Re-fire suppression",
        Kind::Minutes,
        "_default_",
    ),
    column("minimumSampleCount", "Minimum requests", Kind::Count),
    column("shouldCreateAlert", "Create alert", Kind::Boolean),
    column(
        "alertSeverityId",
        "Alert severity",
        Kind::Record("alertSeverity"),
    ),
    column(
        "onCallDutyPolicies",
        "Alert on-call policies",
        Kind::Records,
    ),
    column("alertTitleTemplate", "Alert title template", Kind::Pages),
    column(
        "alertDescriptionTemplate",
        "Alert description template",
        Kind::Pages,
    ),
    column(
        "alertRemediationNotes",
        "Alert remediation notes",
        Kind::Pages,
    ),
    column("isAlertPrivate", "Private alert", Kind::Boolean),
    column("autoResolveAlert", "Auto-resolve alert", Kind::Boolean),
    column("alertLabels", "Alert labels", Kind::Records),
    column("alertOwnerTeams", "Alert owner teams", Kind::Records),
    column("alertOwnerUsers", "Alert owner users", Kind::People),
    column("shouldCreateIncident", "Declare incident", Kind::Boolean),
    column(
        "incidentSeverityId",
        "Incident severity",
        Kind::Record("incidentSeverity"),
    ),
    column(
        "incidentOnCallDutyPolicies",
        "Incident on-call policies",
        Kind::Records,
    ),
    column(
        "incidentTitleTemplate",
        "Incident title template",
        Kind::Pages,
    ),
    column(
        "incidentDescriptionTemplate",
        "Incident description template",
        Kind::Pages,
    ),
    column(
        "incidentRemediationNotes",
        "Incident remediation notes",
        Kind::Pages,
    ),
    column("isIncidentPrivate", "Private incident", Kind::Boolean),
    column(
        "autoResolveIncident",
        "Auto-resolve incident",
        Kind::Boolean,
    ),
    column("incidentLabels", "Incident labels", Kind::Records),
    column("incidentOwnerTeams", "Incident owner teams", Kind::Records),
    column("incidentOwnerUsers", "Incident owner users", Kind::People),
    column(
        "addSloOwnersAsOwners",
        "Add SLO owners as owners",
        Kind::Boolean,
    ),
];

/// What `row` holds under `column`; nothing for a `null`.
fn value<'a>(row: &'a PgRow, column: &str) -> Option<&'a Value> {
    row.get(column).filter(|value| !value.is_null())
}

/// The number `value` is, or its text writes.
fn number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(number) => number.as_f64(),
        Value::String(text) if !text.is_empty() => Some(js::number(text)),
        _ => None,
    }
    .filter(|number| number.is_finite())
}

/// Whether a switch is on: a row holds a boolean, and a request may send its text.
pub(crate) fn boolean(row: &PgRow, column: &str) -> Option<bool> {
    match value(row, column)? {
        Value::Bool(is_on) => Some(*is_on),
        Value::Number(number) => number.as_f64().map(|number| number != 0.0),
        Value::String(text) => match js::trim(text).to_lowercase().as_str() {
            "true" | "1" => Some(true),
            "false" | "0" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// The id `value` is, or the record it is has. PostgreSQL writes ids in small letters, whatever
/// a request wrote.
fn id(value: &Value) -> Option<String> {
    relation_id::read(value).map(|id| js::trim(&id).to_lowercase())
}

/// The ids of a list of records, or of ids.
pub(crate) fn ids(list: Option<&Value>) -> BTreeSet<String> {
    let entries = list.and_then(Value::as_array).into_iter().flatten();
    entries.filter_map(id).collect()
}

/// `value` as a line of a feed holds text: on one line, and its first `most` characters.
fn one_line(value: &str, most: usize) -> String {
    let words = value
        .split(js::is_whitespace)
        .filter(|word| !word.is_empty());
    let text = words.collect::<Vec<_>>().join(" ");
    if js::utf16_len(&text) <= most {
        return text;
    }
    format!("{}…", js::trim_end(js::utf16_prefix(&text, most)))
}

/// What a Metric SLO counts, as its counting reads it.
#[derive(PartialEq)]
struct Metric<'a> {
    name: &'a str,
    kind: Option<&'a str>,
    good_filter: Option<&'a str>,
    good_at_or_under: Option<f64>,
    filter: Option<&'a str>,
}

impl<'a> Metric<'a> {
    fn of(value: Option<&'a Value>) -> Option<Self> {
        let config = value?.as_object()?;
        let part = |name: &str| {
            let text = config.get(name).and_then(Value::as_str).map(js::trim);
            text.filter(|text| !text.is_empty())
        };
        let kind = part("kind").filter(|kind| matches!(*kind, "Counter" | "Histogram"));
        Some(Self {
            name: part("metricName").unwrap_or_default(),
            kind,
            good_filter: part("goodFilter").filter(|_| kind == Some("Counter")),
            good_at_or_under: number(config.get("goodAtOrUnder"))
                .filter(|_| kind == Some("Histogram")),
            filter: part("filter"),
        })
    }

    /// "`http_requests_total`, good when `@http.response.status_code:<500`".
    fn written(&self) -> Option<MarkdownText> {
        if self.name.is_empty() {
            return None;
        }
        let mut parts = vec![FeedMarkdown::code(self.name)];
        let mut say = |words: &'static str, value: MarkdownText| {
            let said = FeedMarkdown::template(&[words, ""], &[MarkdownArg::Markdown(&value)]);
            parts.push(said);
        };
        if let Some(filter) = self.good_filter {
            say("good when ", FeedMarkdown::code(filter));
        }
        if let Some(most) = self.good_at_or_under {
            say("good at or under ", text(&format_slo_feed_number(most, 2)));
        }
        if let Some(filter) = self.filter {
            say("only ", FeedMarkdown::code(filter));
        }
        Some(joined(&parts, ", "))
    }
}

fn joined(parts: &[MarkdownText], between: &str) -> MarkdownText {
    let parts: Vec<MarkdownArg<'_>> = parts.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::join(&parts, between)
}

/// The name of a record: a person's as every line of a feed says it, never an address.
fn name_of(record: Option<&Value>, kind: Kind) -> String {
    let part = |name: &str| record.and_then(|record| record.get(name)?.as_str());
    match kind {
        Kind::People => member_name(part("name"), part("email")),
        _ => js::trim(part("name").unwrap_or_default()).to_string(),
    }
}

/// "production, Tier 1", in order of name; one without a name still counts.
fn names(list: Option<&Value>, kind: Kind) -> MarkdownText {
    let records = list.and_then(Value::as_array).into_iter().flatten();
    let mut names: Vec<String> = records
        .map(|record| name_of(Some(record), kind))
        .map(|name| match name.is_empty() {
            true => "Unnamed".to_string(),
            false => name,
        })
        .collect();
    if names.is_empty() {
        return FeedMarkdown::as_markdown("_none_");
    }
    names.sort_by(|a, b| locale_compare(a, b));
    let others = names.len().saturating_sub(LISTED_NAMES);
    names.truncate(LISTED_NAMES);
    let listed: Vec<MarkdownText> = names
        .iter()
        .map(|name| text(&one_line(name, NAME_LENGTH)))
        .collect();
    and_more(joined(&listed, ", "), others)
}

/// "`listed` and 7 more".
fn and_more(listed: MarkdownText, others: usize) -> MarkdownText {
    if others == 0 {
        return listed;
    }
    FeedMarkdown::template(
        &["", " and ", " more"],
        &[
            MarkdownArg::Markdown(&listed),
            MarkdownArg::Text(&others.to_string()),
        ],
    )
}

impl Column {
    /// Whether `update` writes the column, entries added to its list and taken out of it included.
    pub(crate) fn is_written_by(&self, update: &UpdateBy) -> bool {
        let record = match self.kind {
            Kind::Record(record) => record,
            _ => self.name,
        };
        update.data.contains_key(self.name)
            || update.data.contains_key(record)
            || (update.list_changes.as_ref()).is_some_and(|lists| lists.contains_key(self.name))
    }

    /// Adds to `select` what is read of the column.
    pub(crate) fn select(&self, select: &mut Map<String, Value>) {
        let named = json!({ "_id": true, "name": true });
        let read = match self.kind {
            Kind::Records => named,
            Kind::People => json!({ "_id": true, "name": true, "email": true }),
            Kind::Record(record) => {
                select.insert(record.to_string(), named);
                Value::Bool(true)
            }
            _ => Value::Bool(true),
        };
        select.insert(self.name.to_string(), read);
    }

    /// Whether the column reads the same in both rows.
    pub(crate) fn is_same(&self, before: &PgRow, after: &PgRow) -> bool {
        let (was, is) = (value(before, self.name), value(after, self.name));
        match self.kind {
            Kind::Records | Kind::People => ids(was) == ids(is),
            Kind::Record(_) => was.and_then(id) == is.and_then(id),
            Kind::Boolean => boolean(before, self.name) == boolean(after, self.name),
            Kind::Metric => Metric::of(was) == Metric::of(is),
            Kind::Text | Kind::LongText | Kind::Pages => {
                let text = |value: Option<&Value>| value.map(js::value_to_string);
                let (was, is) = (text(was).unwrap_or_default(), text(is).unwrap_or_default());
                js::trim(&was) == js::trim(&is)
            }
            Kind::Percent
            | Kind::Days
            | Kind::Minutes
            | Kind::Milliseconds
            | Kind::Times
            | Kind::Count => number(was) == number(is),
        }
    }

    /// What `row` holds in the column, as a line writes it.
    fn written(&self, row: &PgRow) -> MarkdownText {
        let value = value(row, self.name);
        let said = match self.kind {
            Kind::Records | Kind::People => Some(names(value, self.kind)),
            Kind::Record(record) => {
                value
                    .and_then(id)
                    .map(|_| match name_of(row.get(record), self.kind).as_str() {
                        "" => FeedMarkdown::as_markdown("_a deleted item_"),
                        name => text(&one_line(name, NAME_LENGTH)),
                    })
            }
            Kind::Boolean => boolean(row, self.name).map(|is_on| match is_on {
                true => text("On"),
                false => text("Off"),
            }),
            Kind::Metric => Metric::of(value).and_then(|metric| metric.written()),
            Kind::Text | Kind::LongText => value
                .map(|value| one_line(&js::value_to_string(value), TEXT_LENGTH))
                .filter(|written| !written.is_empty())
                .map(|written| text(&written)),
            Kind::Pages => None,
            Kind::Minutes => number(value).map(format_slo_feed_minutes),
            Kind::Percent | Kind::Days | Kind::Milliseconds | Kind::Times | Kind::Count => {
                number(value).map(|number| {
                    let short = format_slo_feed_number(number, 2);
                    text(&match self.kind {
                        Kind::Percent => format_slo_feed_percent(number, 3),
                        Kind::Days => pluralize(&short, "day"),
                        Kind::Milliseconds => format!("{short} ms"),
                        Kind::Times => format!("{short}x"),
                        _ => short,
                    })
                })
            }
        };
        said.unwrap_or_else(|| FeedMarkdown::as_markdown(self.unset))
    }
}

/// A column a write changed, and what it holds before and after it.
#[derive(Debug)]
pub(crate) struct Change {
    column: Column,
    from: MarkdownText,
    to: MarkdownText,
}

/// What differs between two rows, of `columns`.
pub(crate) fn changes(columns: &[Column], before: &PgRow, after: &PgRow) -> Vec<Change> {
    let changed = columns
        .iter()
        .filter(|column| !column.is_same(before, after));
    changed
        .map(|column| Change {
            column: *column,
            from: column.written(before),
            to: column.written(after),
        })
        .collect()
}

impl Change {
    /// "**Target**: 99.9% → 99.5%".
    fn detail(&self) -> MarkdownText {
        let title = MarkdownArg::Text(self.column.title);
        if self.column.kind == Kind::Pages {
            return FeedMarkdown::template(&["**", "**: changed"], &[title]);
        }
        FeedMarkdown::template(
            &["**", "**: ", " → ", ""],
            &[
                title,
                MarkdownArg::Markdown(&self.from),
                MarkdownArg::Markdown(&self.to),
            ],
        )
    }
}

/// One short change in full, and several, or a long one, by the names of their columns.
fn summary(changes: &[Change]) -> MarkdownText {
    match changes {
        [one] if !matches!(one.column.kind, Kind::LongText | Kind::Pages) => {
            FeedMarkdown::template(
                &["**", "** changed from ", " to ", ""],
                &[
                    MarkdownArg::Text(one.column.title),
                    MarkdownArg::Markdown(&one.from),
                    MarkdownArg::Markdown(&one.to),
                ],
            )
        }
        _ => {
            let titles: Vec<MarkdownText> = changes
                .iter()
                .map(|change| {
                    let title = MarkdownArg::Text(change.column.title);
                    FeedMarkdown::template(&["**", "**"], &[title])
                })
                .collect();
            let named = match titles.as_slice() {
                [first @ .., last] if !first.is_empty() => FeedMarkdown::template(
                    &["", " and ", ""],
                    &[
                        MarkdownArg::Markdown(&joined(first, ", ")),
                        MarkdownArg::Markdown(last),
                    ],
                ),
                titles => joined(titles, ""),
            };
            FeedMarkdown::template(&["", " changed"], &[MarkdownArg::Markdown(&named)])
        }
    }
}

/// A line of an SLO's feed.
#[derive(Debug)]
pub(crate) struct Line {
    /// `ServiceLevelObjectiveFeedEventType`.
    pub(crate) event_type: &'static str,
    pub(crate) color: &'static str,
    pub(crate) says: SloFeedMarkdownParts,
}

impl Line {
    fn new(
        event_type: &'static str,
        color: &'static str,
        feed_info: MarkdownText,
        details: Vec<MarkdownText>,
    ) -> Self {
        Self {
            event_type,
            color,
            says: SloFeedMarkdownParts {
                feed_info,
                details,
                what_we_do: None,
            },
        }
    }
}

/// "burn rate above 14.4x over 1 hour, confirmed over 5 minutes".
fn condition(rule: &PgRow) -> Option<MarkdownText> {
    let threshold = number(value(rule, "burnRateThreshold"))?;
    let long = format_slo_feed_minutes(number(value(rule, "longWindowInMinutes"))?);
    let short = number(value(rule, "shortWindowInMinutes")).map(format_slo_feed_minutes);
    let confirmed = short.map_or_else(MarkdownText::default, |short| {
        FeedMarkdown::template(&[", confirmed over ", ""], &[MarkdownArg::Markdown(&short)])
    });
    Some(FeedMarkdown::template(
        &["burn rate above ", "x over ", "", ""],
        &[
            MarkdownArg::Text(&format_slo_feed_number(threshold, 2)),
            MarkdownArg::Markdown(&long),
            MarkdownArg::Markdown(&confirmed),
        ],
    ))
}

/// "Rolling 30 days", "Calendar month (UTC)".
fn window(slo: &PgRow) -> MarkdownText {
    let part = |name: &str| value(slo, name).and_then(Value::as_str);
    if part("windowType") == Some("Calendar Month") {
        let timezone = one_line(part("timezone").unwrap_or_default(), TEXT_LENGTH);
        let timezone = if timezone.is_empty() {
            "UTC"
        } else {
            &timezone
        };
        return FeedMarkdown::template(&["Calendar month (", ")"], &[MarkdownArg::Text(timezone)]);
    }
    // One without a length is measured over 30 days.
    let days = number(value(slo, "windowDays")).unwrap_or(30.0);
    let days = pluralize(&format_slo_feed_number(days, 2), "day");
    FeedMarkdown::template(&["Rolling ", ""], &[MarkdownArg::Text(&days)])
}

/// The SLO was made, `by` whom, with the burn rate rules every SLO is made with: they are named
/// here and have no lines of their own.
pub(crate) fn created(
    slo_link: &MarkdownText,
    by: Option<&MarkdownText>,
    slo: &PgRow,
    rules: &[PgRow],
) -> Line {
    let link = MarkdownArg::Markdown(slo_link);
    let (feed_info, made_by) = match by {
        Some(by) => {
            let by = MarkdownArg::Markdown(by);
            (
                FeedMarkdown::template(&["🎯 ", " was created by **", "**."], &[link, by]),
                FeedMarkdown::template(&["**Created by**: ", ""], &[by]),
            )
        }
        None => (
            FeedMarkdown::template(&["🎯 ", " was created."], &[link]),
            FeedMarkdown::as_markdown(
                "**Created by**: No user - it was created through the OneUptime API or by an automation.",
            ),
        ),
    };
    let mut details = vec![made_by];
    let mut say = |around: [&str; 2], value: &MarkdownText| {
        details.push(FeedMarkdown::template(
            &around,
            &[MarkdownArg::Markdown(value)],
        ));
    };
    if let Some(target) = number(value(slo, "targetPercentage")) {
        let target = text(&format_slo_feed_percent(target, 3));
        say(["**Target**: ", ""], &target);
    }
    say(["**Compliance window**: ", ""], &window(slo));
    let written = |name: &str| {
        let written = value(slo, name).and_then(Value::as_str);
        let written = one_line(written.unwrap_or_default(), TEXT_LENGTH);
        (!written.is_empty()).then(|| text(&written))
    };
    if let Some(sli) = written("sliType") {
        say(["**SLI**: ", ""], &sli);
    }
    if let Some(at_risk) = number(value(slo, "atRiskThresholdPercentage")) {
        let at_risk = text(&format_slo_feed_percent(at_risk, 2));
        say(
            ["**At-risk threshold**: ", " of the error budget remaining"],
            &at_risk,
        );
    }
    let rules: Vec<MarkdownText> = rules
        .iter()
        .map(|rule| {
            let name = rule_name(rule, TEXT_LENGTH);
            let name = MarkdownArg::Text(&name);
            match condition(rule) {
                Some(condition) => FeedMarkdown::template(
                    &["", " (", ")"],
                    &[name, MarkdownArg::Markdown(&condition)],
                ),
                None => FeedMarkdown::template(&["", ""], &[name]),
            }
        })
        .collect();
    if !rules.is_empty() {
        say(["**Default burn rate rules**: ", ""], &joined(&rules, "; "));
    }
    if let Some(description) = written("description") {
        say(["**Description**: ", ""], &description);
    }
    Line::new(
        "ServiceLevelObjectiveCreated",
        GREEN_500,
        feed_info,
        details,
    )
}

/// `changes` of the SLO, one line for them all.
pub(crate) fn updated(slo_link: &MarkdownText, changes: &[Change]) -> Line {
    Line::new(
        "ServiceLevelObjectiveUpdated",
        GRAY_500,
        FeedMarkdown::template(
            &["📝 ", " was updated: ", "."],
            &[
                MarkdownArg::Markdown(slo_link),
                MarkdownArg::Markdown(&summary(changes)),
            ],
        ),
        changes.iter().map(Change::detail).collect(),
    )
}

/// A line of fixed words around the SLO's link, with fixed details.
fn about(
    slo_link: &MarkdownText,
    event_type: &'static str,
    color: &'static str,
    around: [&str; 2],
    details: &str,
) -> Line {
    Line::new(
        event_type,
        color,
        FeedMarkdown::template(&around, &[MarkdownArg::Markdown(slo_link)]),
        vec![FeedMarkdown::as_markdown(details)],
    )
}

/// The SLO was switched on or off.
pub(crate) fn switched(slo_link: &MarkdownText, is_enabled: bool, is_archived: bool) -> Line {
    if !is_enabled {
        return about(
            slo_link,
            "ServiceLevelObjectiveDisabled",
            GRAY_500,
            ["⏸️ ", " was disabled."],
            "A disabled SLO is not evaluated: its SLI, error budget and status stop updating and its burn rate rules do not fire. Any burn rate alerts and incidents its rules had open were resolved.",
        );
    }
    about(
        slo_link,
        "ServiceLevelObjectiveEnabled",
        GREEN_500,
        ["▶️ ", " was enabled."],
        if is_archived {
            "The SLO is still archived, so it stays out of evaluation until it is restored from the archive."
        } else {
            "Evaluation resumes on the next worker tick, which recalculates the SLI, error budget and status."
        },
    )
}

/// The SLO was archived, or restored.
pub(crate) fn archived(slo_link: &MarkdownText, is_archived: bool, is_enabled: bool) -> Line {
    if is_archived {
        return about(
            slo_link,
            "ServiceLevelObjectiveArchived",
            YELLOW_500,
            ["🗄️ ", " was archived."],
            "Archived SLOs are hidden from the SLO list and are not evaluated. Any burn rate alerts and incidents its rules had open were resolved.",
        );
    }
    about(
        slo_link,
        "ServiceLevelObjectiveRestored",
        BLUE_500,
        ["♻️ ", " was restored from the archive."],
        if is_enabled {
            "The SLO is back on the SLO list and is evaluated again from the next worker tick."
        } else {
            "The SLO is back on the SLO list. It is still disabled, so it is not evaluated until it is enabled."
        },
    )
}

/// Somebody added `monitors` to the SLO, or took them off: each one's name and page.
pub(crate) fn monitors_changed(
    slo_link: &MarkdownText,
    mut monitors: Vec<(String, String)>,
    were_added: bool,
) -> Line {
    monitors.sort_by(|(a, _), (b, _)| locale_compare(a, b));
    let links: Vec<MarkdownText> = monitors
        .iter()
        .map(|(name, page)| {
            let name = match one_line(name, NAME_LENGTH) {
                name if name.is_empty() => "Unnamed monitor".to_string(),
                name => name,
            };
            FeedMarkdown::link(MarkdownArg::Text(&name), page)
        })
        .collect();
    let slo = MarkdownArg::Markdown(slo_link);
    let (event_type, color, one, several, title) = if were_added {
        (
            "MonitorsAttached",
            BLUE_500,
            ["🔗 Monitor ", " was attached to ", "."],
            ["🔗 ", " monitors were attached to ", ": ", "."],
            "**Monitors attached**:",
        )
    } else {
        (
            "MonitorsDetached",
            ORANGE_500,
            ["✂️ Monitor ", " was detached from ", "."],
            ["✂️ ", " monitors were detached from ", ": ", "."],
            "**Monitors detached**:",
        )
    };
    let feed_info = match links.as_slice() {
        [monitor] => FeedMarkdown::template(&one, &[MarkdownArg::Markdown(monitor), slo]),
        _ => {
            let named = &links[..links.len().min(NAMED_MONITORS)];
            let named = and_more(joined(named, ", "), links.len() - named.len());
            FeedMarkdown::template(
                &several,
                &[
                    MarkdownArg::Text(&links.len().to_string()),
                    slo,
                    MarkdownArg::Markdown(&named),
                ],
            )
        }
    };
    let listed: Vec<MarkdownArg<'_>> = links
        .iter()
        .take(LISTED_MONITORS)
        .map(MarkdownArg::Markdown)
        .collect();
    let others = links.len() - listed.len();
    let mut list = FeedMarkdown::bullet_list(&listed, None);
    if others > 0 {
        list = FeedMarkdown::template(
            &["", "\n- and ", " more"],
            &[
                MarkdownArg::Markdown(&list),
                MarkdownArg::Text(&others.to_string()),
            ],
        );
    }
    let details = vec![
        FeedMarkdown::as_markdown(title),
        list,
        FeedMarkdown::as_markdown(
            "The SLO is measured against its new monitor set from the next worker tick.",
        ),
    ];
    Line::new(event_type, color, feed_info, details)
}

fn rule_name(rule: &PgRow, most: usize) -> String {
    let name = value(rule, "name").and_then(Value::as_str);
    match one_line(name.unwrap_or_default(), most) {
        name if name.is_empty() => "Unnamed rule".to_string(),
        name => name,
    }
}

/// A line around the name of a burn rate rule and the SLO.
fn about_rule(
    (rule, slo_link): (&PgRow, &MarkdownText),
    event_type: &'static str,
    color: &'static str,
    (between, end): (&str, &str),
    details: Vec<MarkdownText>,
) -> Line {
    let around = ["🔥 Burn rate rule **", between, end];
    let name = rule_name(rule, NAME_LENGTH);
    let about = [MarkdownArg::Text(&name), MarkdownArg::Markdown(slo_link)];
    let feed_info = FeedMarkdown::template(&around, &about);
    Line::new(event_type, color, feed_info, details)
}

fn fires_on(rule: &PgRow) -> Option<MarkdownText> {
    condition(rule).map(|condition| {
        FeedMarkdown::template(
            &["**Fires on**: ", ""],
            &[MarkdownArg::Markdown(&condition)],
        )
    })
}

/// A burn rate rule was added: when it fires, what it does then, and whether it is on.
pub(crate) fn rule_added(slo_link: &MarkdownText, rule: &PgRow) -> Line {
    let mut details: Vec<MarkdownText> = fires_on(rule).into_iter().collect();
    let raises_alert = boolean(rule, "shouldCreateAlert");
    let declares_incident = boolean(rule, "shouldCreateIncident");
    if raises_alert.is_some() || declares_incident.is_some() {
        // A rule raises an alert unless it says it does not.
        details.push(FeedMarkdown::as_markdown(
            match (raises_alert != Some(false), declares_incident == Some(true)) {
                (true, true) => "**When it fires**: it raises an alert and declares an incident",
                (true, false) => "**When it fires**: it raises an alert",
                (false, true) => "**When it fires**: it declares an incident",
                (false, false) => "**When it fires**: it raises nothing",
            },
        ));
    }
    if let Some(is_enabled) = boolean(rule, "isEnabled") {
        details.push(FeedMarkdown::as_markdown(if is_enabled {
            "**Enabled**: Yes"
        } else {
            "**Enabled**: No"
        }));
    }
    about_rule(
        (rule, slo_link),
        "BurnRateRuleAdded",
        GRAY_500,
        ("** was added to ", "."),
        details,
    )
}

/// `changes` of a burn rate rule, one line for them all: switching it on or off has its own
/// words, as that is what people look for.
pub(crate) fn rule_changed(slo_link: &MarkdownText, rule: &PgRow, changes: &[Change]) -> Line {
    const CHANGED: &str = "BurnRateRuleChanged";
    let about = (rule, slo_link);
    if let [only] = changes {
        if only.column.name == "isEnabled" {
            let (color, end, details) = if boolean(rule, "isEnabled") == Some(true) {
                (
                    GREEN_500,
                    " was enabled.",
                    "The rule is evaluated again on the next worker tick.",
                )
            } else {
                (
                    GRAY_500,
                    " was disabled.",
                    "A disabled rule does not fire. Any alerts and incidents it had open were resolved.",
                )
            };
            let details = vec![FeedMarkdown::as_markdown(details)];
            return about_rule(about, CHANGED, color, ("** on ", end), details);
        }
    }
    let mut line = about_rule(
        about,
        CHANGED,
        GRAY_500,
        ("** on ", " was updated: "),
        changes.iter().map(Change::detail).collect(),
    );
    line.says.feed_info = FeedMarkdown::template(
        &["", "", "."],
        &[
            MarkdownArg::Markdown(&line.says.feed_info),
            MarkdownArg::Markdown(&summary(changes)),
        ],
    );
    line
}

/// A burn rate rule was deleted.
pub(crate) fn rule_removed(slo_link: &MarkdownText, rule: &PgRow) -> Line {
    let mut details: Vec<MarkdownText> = fires_on(rule).into_iter().collect();
    details.push(FeedMarkdown::as_markdown(
        "Any alerts and incidents the rule had open were resolved.",
    ));
    about_rule(
        (rule, slo_link),
        "BurnRateRuleRemoved",
        RED_500,
        ("** was removed from ", "."),
        details,
    )
}

#[cfg(test)]
mod tests;
