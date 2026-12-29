//! What an edit changed of an incident, an alert, an episode, a maintenance event or a monitor, as
//! one entry of its feed that its Slack, Microsoft Teams, Mattermost and Matrix channels hear (the
//! end of Node's `IncidentService.onUpdateSuccess`, `AlertService.onUpdateSuccess`,
//! `ScheduledMaintenanceService.onUpdateSuccess` and `MonitorService.onUpdateSuccess`, with
//! `EventFieldChange`, `ScheduledMaintenanceFieldChange` and `CustomFieldFeedChange`): a section
//! for each thing that is another than before, and the updates those are, for the rules that
//! choose them. An edit that changes nothing says nothing. An episode's and a maintenance event's
//! entries are kept to their feeds.

use crate::created_entries::{
    affected_lines, date, moment as moment_of, moment_text, select_affected,
};
use crate::custom_fields::dates::{calendar_day, moment};
use crate::entry_text::{first_lines_with_link, EntryText};
use crate::feed::{color_of, columns, text_of, BLUE_500, GRAY_500, YELLOW_500};
use crate::incident_feed::FeedApiKeyActor;
use crate::js;
use crate::record_entries::{RecordEntry, RecordFeeds, RecordName};
use crate::report_schedule::{read_stored_recurring, IntervalType, Recurring};
use ou_db_pg::workspace_messaging::{
    LessDescription, WorkspaceEventType, WorkspaceRecord, WorkspaceUpdateKind,
};
use ou_db_pg::{find_table, relation_id, DbError, InteractionProps, PgRow, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_schema_ir::PgTableDescriptor;
use ou_wire::LIMIT_MAX;
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// The most custom fields an entry names, and the longest value it shows of one.
const MAX_CUSTOM_FIELDS: usize = 20;
const MAX_CUSTOM_FIELD_LENGTH: usize = 200;

/// How a text of a record is shown in its section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shown {
    /// As typed, on one line: a title, a name.
    Line,
    /// As the Markdown it was written in.
    Markdown,
    /// As typed, its line breaks kept: a monitor's description (`FeedMarkdown.multilineText`).
    Lines,
    /// A time.
    Moment,
    /// How long before an event its subscribers are reminded of it.
    Reminders,
}

/// A text column of a record: what its section is headed, and what it says when it is emptied.
struct TextColumn {
    column: &'static str,
    heading: &'static str,
    when_empty: &'static str,
    shown: Shown,
}

impl TextColumn {
    /// What a record holds of it: equal for two that read the same.
    fn held(&self, row: &PgRow) -> String {
        match self.shown {
            Shown::Line | Shown::Markdown | Shown::Lines => {
                let value = text_of(row, self.column).unwrap_or_default();
                value.replace("\r\n", "\n").trim().to_string()
            }
            Shown::Moment => moment_of(row, self.column)
                .map(|at| at.to_rfc3339())
                .unwrap_or_default(),
            Shown::Reminders => reminders(row.get(self.column)).join("\n"),
        }
    }

    /// How a record's entry shows it, `held` being what it holds.
    fn markdown(&self, row: &PgRow, held: &str) -> MarkdownText {
        let as_typed = |text: &str| FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(text)]);
        if held.is_empty() {
            return as_typed(self.when_empty);
        }
        match self.shown {
            Shown::Line => as_typed(held),
            Shown::Markdown => FeedMarkdown::as_markdown(held),
            Shown::Lines => FeedMarkdown::multiline_text(held),
            Shown::Moment => as_typed(&date(row, self.column).unwrap_or_default()),
            Shown::Reminders => {
                let reminders: Vec<MarkdownArg<'_>> = held.lines().map(MarkdownArg::Text).collect();
                FeedMarkdown::bullet_list(&reminders, None)
            }
        }
    }
}

/// How long before an event its subscribers are reminded of it, each once and the longest first:
/// "1 Week", "2 Days".
fn reminders(list: Option<&Value>) -> Vec<String> {
    let mut reminders: Vec<Recurring> = list
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|reminder| read_stored_recurring(Some(reminder)))
        .collect();
    let rank = |reminder: &Recurring| match reminder.interval_type {
        IntervalType::Year => 0,
        IntervalType::Month => 1,
        IntervalType::Week => 2,
        IntervalType::Day => 3,
        IntervalType::Hour => 4,
    };
    reminders.sort_by(|a, b| {
        rank(a)
            .cmp(&rank(b))
            .then(b.interval_count.total_cmp(&a.interval_count))
    });
    let mut named: Vec<String> = reminders
        .iter()
        .map(|reminder| {
            let count = reminder.interval_count;
            let plural = if count == 1.0 { "" } else { "s" };
            format!("{count} {}{plural}", reminder.interval_type.as_str())
        })
        .collect();
    named.dedup();
    named
}

/// A list of the project's records: its labels, its status pages.
struct NamedList {
    relation: &'static str,
    heading: &'static str,
    when_empty: &'static str,
}

const LABELS: NamedList = NamedList {
    relation: "labels",
    heading: "🏷️ Labels",
    when_empty: "All labels removed.",
};

/// A record's one related record of a list of the project's: its severity, its postmortem status.
struct Picked {
    /// The column that names it, and the relation.
    column: &'static str,
    relation: &'static str,
    heading: &'static str,
    /// What it says when none is picked any more; nothing for none.
    when_empty: Option<&'static str>,
    kind: WorkspaceUpdateKind,
}

/// What an edit of a kind of record can change.
struct Edits {
    entry_type: &'static str,
    /// The type of the entry of an edit that changes nothing but the severity, said in the
    /// severity's color; none for a kind that tells of it as of anything else.
    severity_entry_type: Option<&'static str>,
    /// The table of the project's custom fields of the kind; none for a kind whose entry does not
    /// tell of them.
    custom_fields: Option<&'static str>,
    texts: &'static [TextColumn],
    lists: &'static [NamedList],
    picked: &'static [Picked],
    /// Whether its entry tells of the monitors it affects.
    tells_monitors: bool,
    /// Whether it tells of everything it affects.
    tells_resources: bool,
    has_monitor_status: bool,
    /// Whether its channels hear of it.
    is_posted: bool,
    /// How its entry opens, with the record's name and whether a person or a key made the change.
    opening: fn(&RecordName, bool) -> MarkdownText,
}

const fn texts(description: &'static str) -> [TextColumn; 4] {
    [
        TextColumn {
            column: "title",
            heading: "Title",
            when_empty: "No title provided.",
            shown: Shown::Line,
        },
        TextColumn {
            column: "rootCause",
            heading: "📄 Root Cause",
            when_empty: "Root cause removed.",
            shown: Shown::Markdown,
        },
        TextColumn {
            column: "description",
            heading: description,
            when_empty: "No description provided.",
            shown: Shown::Markdown,
        },
        TextColumn {
            column: "remediationNotes",
            heading: "🎯 Remediation Notes",
            when_empty: "Remediation notes removed.",
            shown: Shown::Markdown,
        },
    ]
}

/// "✏️ Updated [Incident INC-7](…)." after the name of who made the change, which its message
/// opens with; "**[Incident INC-7](…) was updated.**" for a change nobody made by hand.
fn record_opening(name: &RecordName, has_author: bool) -> MarkdownText {
    let name = name.markdown();
    if has_author {
        FeedMarkdown::template(&["✏️ Updated ", "."], &[MarkdownArg::Markdown(&name)])
    } else {
        FeedMarkdown::template(&["**", " was updated.**"], &[MarkdownArg::Markdown(&name)])
    }
}

fn maintenance_opening(_: &RecordName, _: bool) -> MarkdownText {
    FeedMarkdown::as_markdown("**Scheduled Maintenance was updated.**")
}

/// A monitor's: "✏️ Updated Monitor **[API](…)**.", else "Monitor **[API](…) was updated.**".
fn monitor_opening(name: &RecordName, has_author: bool) -> MarkdownText {
    let link = FeedMarkdown::link(MarkdownArg::Text(&name.number), &name.link);
    if has_author {
        FeedMarkdown::template(
            &["✏️ Updated Monitor **", "**."],
            &[MarkdownArg::Markdown(&link)],
        )
    } else {
        FeedMarkdown::template(
            &["Monitor **", " was updated.**"],
            &[MarkdownArg::Markdown(&link)],
        )
    }
}

const INCIDENT_TEXTS: [TextColumn; 4] = texts("Incident Description");
const ALERT_TEXTS: [TextColumn; 4] = texts("Alert Description");
const ALERT_EPISODE_TEXTS: [TextColumn; 4] = texts("Episode Description");
const INCIDENT_EPISODE_TEXTS: [TextColumn; 5] = {
    let [title, root_cause, description, remediation_notes] = texts("Episode Description");
    let postmortem_note = TextColumn {
        column: "postmortemNote",
        heading: "📘 Postmortem Note",
        when_empty: "Postmortem note removed.",
        shown: Shown::Markdown,
    };
    [
        title,
        root_cause,
        description,
        remediation_notes,
        postmortem_note,
    ]
};

const INCIDENT: Edits = Edits {
    entry_type: "IncidentUpdated",
    severity_entry_type: None,
    custom_fields: Some("IncidentCustomField"),
    texts: &INCIDENT_TEXTS,
    lists: &[LABELS],
    picked: &[
        Picked {
            column: "postmortemStatusId",
            relation: "postmortemStatus",
            heading: "📘 Postmortem Status",
            when_empty: None,
            kind: WorkspaceUpdateKind::Postmortem,
        },
        Picked {
            column: "incidentSeverityId",
            relation: "incidentSeverity",
            heading: "⚠️ Incident Severity",
            when_empty: None,
            kind: WorkspaceUpdateKind::SeverityChanges,
        },
    ],
    tells_monitors: true,
    tells_resources: false,
    has_monitor_status: true,
    is_posted: true,
    opening: record_opening,
};

const ALERT: Edits = Edits {
    entry_type: "AlertUpdated",
    severity_entry_type: None,
    custom_fields: Some("AlertCustomField"),
    texts: &ALERT_TEXTS,
    lists: &[LABELS],
    picked: &[Picked {
        column: "alertSeverityId",
        relation: "alertSeverity",
        heading: "⚠️ Alert Severity",
        when_empty: None,
        kind: WorkspaceUpdateKind::SeverityChanges,
    }],
    tells_monitors: true,
    tells_resources: false,
    has_monitor_status: false,
    is_posted: true,
    opening: record_opening,
};

const fn episode(texts: &'static [TextColumn], severity: &'static [Picked]) -> Edits {
    Edits {
        entry_type: "EpisodeUpdated",
        severity_entry_type: Some("SeverityChanged"),
        custom_fields: None,
        texts,
        lists: &[LABELS],
        picked: severity,
        tells_monitors: false,
        tells_resources: false,
        has_monitor_status: false,
        is_posted: false,
        opening: record_opening,
    }
}

const INCIDENT_EPISODE: Edits = episode(
    &INCIDENT_EPISODE_TEXTS,
    &[Picked {
        column: "incidentSeverityId",
        relation: "incidentSeverity",
        heading: "⚠️ Episode Severity",
        when_empty: None,
        kind: WorkspaceUpdateKind::SeverityChanges,
    }],
);

const ALERT_EPISODE: Edits = episode(
    &ALERT_EPISODE_TEXTS,
    &[Picked {
        column: "alertSeverityId",
        relation: "alertSeverity",
        heading: "⚠️ Episode Severity",
        when_empty: None,
        kind: WorkspaceUpdateKind::SeverityChanges,
    }],
);

const fn time(column: &'static str, heading: &'static str, when_empty: &'static str) -> TextColumn {
    TextColumn {
        column,
        heading,
        when_empty,
        shown: Shown::Moment,
    }
}

const MAINTENANCE: Edits = Edits {
    entry_type: "ScheduledMaintenanceUpdated",
    severity_entry_type: None,
    custom_fields: None,
    texts: &[
        TextColumn {
            column: "title",
            heading: "Title",
            when_empty: "No title provided.",
            shown: Shown::Line,
        },
        time("startsAt", "Starts At", "No time provided."),
        time("endsAt", "Ends At", "No time provided."),
        time(
            "publishOnStatusPageAt",
            "Publish on Status Page At",
            "Cleared, so it is published right away.",
        ),
        TextColumn {
            column: "description",
            heading: "Scheduled Maintenance Description",
            when_empty: "No description provided.",
            shown: Shown::Markdown,
        },
        TextColumn {
            column: "sendSubscriberNotificationsOnBeforeTheEvent",
            heading: "Notify Subscribers Before Event Starts",
            when_empty: "No reminders before the event.",
            shown: Shown::Reminders,
        },
    ],
    lists: &[
        NamedList {
            relation: "statusPages",
            heading: "Shown on Status Pages",
            when_empty: "Not shown on any status page.",
        },
        LABELS,
    ],
    picked: &[Picked {
        column: "changeMonitorStatusToId",
        relation: "changeMonitorStatusTo",
        heading: "Change Monitor Status to",
        when_empty: Some("Monitors keep their status."),
        kind: WorkspaceUpdateKind::Other,
    }],
    tells_monitors: true,
    tells_resources: true,
    has_monitor_status: false,
    is_posted: false,
    opening: maintenance_opening,
};

/// A monitor's name and description, both shown as typed, and its labels (`MONITOR_FIELDS`).
const MONITOR: Edits = Edits {
    entry_type: "MonitorUpdated",
    severity_entry_type: None,
    custom_fields: None,
    texts: &[
        TextColumn {
            column: "name",
            heading: "Name",
            when_empty: "No name provided.",
            shown: Shown::Line,
        },
        TextColumn {
            column: "description",
            heading: "Monitor Description",
            when_empty: "No description provided.",
            shown: Shown::Lines,
        },
    ],
    lists: &[LABELS],
    picked: &[],
    tells_monitors: false,
    tells_resources: false,
    has_monitor_status: false,
    is_posted: true,
    opening: monitor_opening,
};

const fn edits_of(record: WorkspaceEventType) -> Option<&'static Edits> {
    match record {
        WorkspaceEventType::Incident => Some(&INCIDENT),
        WorkspaceEventType::Alert => Some(&ALERT),
        WorkspaceEventType::IncidentEpisode => Some(&INCIDENT_EPISODE),
        WorkspaceEventType::AlertEpisode => Some(&ALERT_EPISODE),
        WorkspaceEventType::ScheduledMaintenance => Some(&MAINTENANCE),
        WorkspaceEventType::Monitor => Some(&MONITOR),
        _ => None,
    }
}

/// The columns an edit writes that its entry tells of, by any name a write gives them.
fn is_told(edits: &Edits, column: &str) -> bool {
    edits.texts.iter().any(|text| text.column == column)
        || edits
            .picked
            .iter()
            .any(|picked| picked.column == column || picked.relation == column)
        || edits.lists.iter().any(|list| list.relation == column)
        || edits.custom_fields.is_some() && column == "customFields"
        || edits.tells_monitors && matches!(column, "monitors" | "monitor" | "monitorId")
        || edits.has_monitor_status
            && matches!(column, "changeMonitorStatusToId" | "changeMonitorStatusTo")
}

/// What to read of a record before an edit and after it, to tell what the edit changed; none when
/// `written` changes nothing that is told.
pub fn select_to_tell(record: WorkspaceEventType, written: &PgRow) -> Option<Map<String, Value>> {
    let edits = edits_of(record)?;
    let table = record.table().and_then(find_table)?;
    let affected = if edits.tells_resources {
        select_affected(table)
    } else {
        Map::new()
    };
    if !written
        .keys()
        .any(|column| is_told(edits, column) || affected.contains_key(column))
    {
        return None;
    }
    let mut select = columns(&["_id", "projectId"]);
    if edits.custom_fields.is_some() {
        select.insert("customFields".to_string(), json!(true));
    }
    for text in edits.texts {
        select.insert(text.column.to_string(), json!(true));
    }
    let mut relations: Vec<&str> = edits.lists.iter().map(|list| list.relation).collect();
    if edits.tells_monitors {
        relations.extend(["monitors", "monitor"]);
    }
    relations.extend(edits.picked.iter().map(|picked| picked.relation));
    if edits.has_monitor_status {
        relations.push("changeMonitorStatusTo");
    }
    for relation in relations {
        if table
            .relations()
            .iter()
            .any(|known| known.property_name == relation)
        {
            select.insert(
                relation.to_string(),
                json!({ "_id": true, "name": true, "projectId": true }),
            );
        }
    }
    if edits.severity_entry_type.is_some() {
        for picked in edits.picked {
            if let Some(Value::Object(read)) = select.get_mut(picked.relation) {
                read.insert("color".to_string(), json!(true));
            }
        }
    }
    select.extend(affected);
    Some(select)
}

/// Leaves in `row` what an edit that writes `written` changes of its record, by the name of a
/// column or by that of the id it goes by.
pub(crate) fn keep_written(row: &mut PgRow, written: &PgRow) {
    row.retain(|column, _| {
        written.contains_key(column) || written.contains_key(&format!("{column}Id"))
    });
}

/// The columns an edit writes, carried with its owed line: picked relation ids (such as an
/// episode's severity) keep the id this write wrote so a later concurrent write cannot replace it
/// before this write's feed entry is built, while other columns keep only their names.
pub(crate) fn carried_written(record: WorkspaceEventType, written: &PgRow) -> PgRow {
    let picked = edits_of(record).map(|edits| edits.picked).unwrap_or(&[]);
    written
        .iter()
        .map(|(column, value)| {
            let is_picked = picked
                .iter()
                .any(|item| item.column == column || item.relation == column);
            let carried = if is_picked {
                match relation_id::read(value) {
                    Some(id) if !id.is_empty() => Value::String(id),
                    _ => Value::String(String::new()),
                }
            } else {
                Value::Null
            };
            (column.clone(), carried)
        })
        .collect()
}

/// What a carried `written` row says was written for a `picked` relation: `Some(Some(id))` for a
/// concrete target id, `Some(None)` when explicitly cleared, and `None` when not carried (or a
/// legacy `null` placeholder).
fn written_picked_id(written: &PgRow, picked: &Picked) -> Option<Option<String>> {
    for key in [picked.column, picked.relation] {
        let Some(value) = written.get(key) else {
            continue;
        };
        if value.is_null() {
            continue;
        }
        if value.as_str() == Some("") {
            return Some(None);
        }
        if let Some(id) = relation_id::read(value) {
            return Some(Some(id));
        }
    }
    None
}

/// Replaces any `picked` relation on `after` whose value in Postgres was already overwritten by a
/// later concurrent update with the exact target row that this update wrote.
async fn resolve_written_picked(
    service: &PgService,
    table: &'static PgTableDescriptor,
    edits: &Edits,
    written: &PgRow,
    after: &mut PgRow,
    root: &InteractionProps,
) -> Result<(), DbError> {
    for picked in edits.picked {
        let Some(target) = written_picked_id(written, picked) else {
            continue;
        };
        let Some(target_id) = target else {
            after.remove(picked.relation);
            continue;
        };
        let already_matches = after
            .get(picked.relation)
            .and_then(|row| row.get("_id"))
            .and_then(Value::as_str)
            .is_some_and(|id| id.eq_ignore_ascii_case(&target_id));
        if already_matches || Uuid::parse_str(&target_id).is_err() {
            continue;
        }
        let Some(target_table) = table
            .relations()
            .iter()
            .find(|rel| rel.property_name == picked.relation)
            .and_then(|rel| find_table(rel.target_table))
        else {
            continue;
        };
        let mut select = columns(&["_id", "name", "projectId"]);
        if edits.severity_entry_type.is_some() {
            select.insert("color".to_string(), json!(true));
        }
        let query = Map::from_iter([("_id".to_string(), json!(target_id))]);
        let found = service
            .find_by(target_table, query, Some(&select), None, 0, 1, root, false)
            .await?;
        match found.rows.into_iter().next() {
            Some(row) => {
                after.insert(picked.relation.to_string(), Value::Object(row));
            }
            None => {
                after.remove(picked.relation);
            }
        }
    }
    Ok(())
}

/// A related record's id and name.
type Related<'a> = (&'a str, &'a str);

/// The records a relation holds: a list, or the one.
fn related<'a>(row: &'a PgRow, relation: &str) -> Vec<Related<'a>> {
    let read = |related: &'a Value| {
        let text = |key: &str| related.get(key).and_then(Value::as_str).unwrap_or_default();
        Some((text("_id"), text("name"))).filter(|(id, _)| !id.is_empty())
    };
    match row.get(relation) {
        Some(Value::Array(related)) => related.iter().filter_map(read).collect(),
        Some(related @ Value::Object(_)) => read(related).into_iter().collect(),
        _ => Vec::new(),
    }
}

/// Those of `of` that `than` has not.
fn more_of<'a>(of: &[Related<'a>], than: &[Related<'_>]) -> Vec<Related<'a>> {
    of.iter()
        .filter(|(id, _)| !than.iter().any(|(known, _)| known.eq_ignore_ascii_case(id)))
        .copied()
        .collect()
}

/// `\n\n**<heading>**:\n\n<said>`.
fn section(heading: &str, said: MarkdownArg<'_>) -> String {
    let opening = format!("\n\n**{heading}**:\n\n");
    FeedMarkdown::template(&[&opening, ""], &[said]).into_string()
}

/// Says the texts an edit changed of the record whose page is `page`.
fn text_changes(edits: &Edits, page: &str, before: &PgRow, after: &PgRow, said: &mut Said) {
    for text in edits.texts {
        let now = text.held(after);
        if now == text.held(before) {
            continue;
        }
        let markdown = text.markdown(after, &now);
        let whole = section(text.heading, MarkdownArg::Markdown(&markdown));
        if text.column != "description" || now.is_empty() {
            said.add(WorkspaceUpdateKind::Edits, whole);
            continue;
        }
        let first_lines = first_lines_with_link(markdown.as_str(), page);
        let first_lines = FeedMarkdown::as_markdown(&first_lines);
        let less = LessDescription {
            first_lines: section(text.heading, MarkdownArg::Markdown(&first_lines)),
            none: format!("\n\n**{}** changed.", text.heading),
        };
        said.sections.push_description(&whole, &less);
        said.add_kind(WorkspaceUpdateKind::Edits);
    }
}

/// Whether a list names other records than before.
fn is_list_changed(before: &PgRow, after: &PgRow, relation: &str) -> bool {
    let (before, after) = (related(before, relation), related(after, relation));
    !more_of(&before, &after).is_empty() || !more_of(&after, &before).is_empty()
}

fn list_changes(edits: &Edits, before: &PgRow, after: &PgRow, said: &mut Said) {
    for list in edits.lists {
        if !is_list_changed(before, after, list.relation) {
            continue;
        }
        let after = related(after, list.relation);
        let mut names: Vec<&str> = after.iter().map(|(_, name)| *name).collect();
        names.sort_by_key(|name| name.to_lowercase());
        let names: Vec<MarkdownArg<'_>> = names.into_iter().map(MarkdownArg::Text).collect();
        let names = FeedMarkdown::bullet_list(&names, Some(list.when_empty));
        said.add(
            WorkspaceUpdateKind::Edits,
            section(list.heading, MarkdownArg::Markdown(&names)),
        );
    }
}

fn picked_changes(edits: &Edits, before: &PgRow, after: &PgRow, said: &mut Said) {
    for picked in edits.picked {
        let (was, is) = (
            related(before, picked.relation),
            related(after, picked.relation),
        );
        let now = match is.first() {
            Some((_, name)) if !more_of(&is, &was).is_empty() => Some(*name),
            None if !was.is_empty() => picked.when_empty,
            _ => None,
        };
        if let Some(now) = now {
            said.add(picked.kind, section(picked.heading, MarkdownArg::Text(now)));
        }
    }
}

/// "Episode severity changed to **Critical**", in the color of the severity `after` has: what is
/// said when OneUptime raises it for a more severe record that joined the episode, and when
/// somebody picks another and changes nothing else (`IncidentEpisodeService.updateEpisodeSeverity`).
fn severity_entry(entry_type: &'static str, edits: &Edits, after: &PgRow) -> Option<RecordEntry> {
    let severity = edits
        .picked
        .iter()
        .find_map(|picked| after.get(picked.relation)?.as_object())?;
    let said = FeedMarkdown::template(
        &["Episode severity changed to **", "**"],
        &[MarkdownArg::Text(text_of(severity, "name")?)],
    );
    let color = color_of(severity).unwrap_or(YELLOW_500);
    Some(RecordEntry::new(entry_type, said.into_string()).color(color))
}

/// Says what an event affects now, when an edit changed that. One that affects nothing any more
/// has the monitors taken off it named, and here that it lost something else.
fn resource_changes(
    feeds: &RecordFeeds,
    record: &WorkspaceRecord,
    before: &PgRow,
    after_written: &PgRow,
    after_full: &PgRow,
    said: &mut Said,
) {
    let Some(table) = record.event_type.table().and_then(find_table) else {
        return;
    };
    let changed: Vec<String> = select_affected(table)
        .into_iter()
        .map(|(list, _)| list)
        .filter(|list| is_list_changed(before, after_written, list))
        .collect();
    let affected = affected_lines(&feeds.dashboard_url, &record.project_id, after_full);
    let affected = if !affected.is_empty() && !changed.is_empty() {
        affected.join("\n")
    } else if changed.iter().any(|list| list != "monitors") {
        "No other affected resources.".to_string()
    } else {
        return;
    };
    let affected = FeedMarkdown::as_markdown(&affected);
    said.add(
        WorkspaceUpdateKind::Edits,
        section("Resources Affected", MarkdownArg::Markdown(&affected)),
    );
}

/// The monitors a record affects: an incident's, or an alert's one.
fn monitors(row: &PgRow) -> Vec<Related<'_>> {
    ["monitors", "monitor"]
        .into_iter()
        .flat_map(|relation| related(row, relation))
        .collect()
}

fn monitor_changes(
    feeds: &RecordFeeds,
    record: &WorkspaceRecord,
    before: &PgRow,
    after: &PgRow,
    said: &mut Said,
) {
    let (was, is) = (monitors(before), monitors(after));
    for (heading, changed) in [
        ("🗑️ Monitors Removed", more_of(&was, &is)),
        ("🌎 Monitors Added", more_of(&is, &was)),
    ] {
        if changed.is_empty() {
            continue;
        }
        let links: Vec<MarkdownText> = changed
            .into_iter()
            .map(|(id, name)| {
                let project_id = record.project_id.as_str();
                let monitor = WorkspaceRecord::new(project_id, WorkspaceEventType::Monitor, id);
                FeedMarkdown::link(MarkdownArg::Text(name), &feeds.link(&monitor))
            })
            .collect();
        let links: Vec<MarkdownArg<'_>> = links.iter().map(MarkdownArg::Markdown).collect();
        let list = FeedMarkdown::bullet_list(&links, None);
        said.add(
            WorkspaceUpdateKind::Edits,
            section(heading, MarkdownArg::Markdown(&list)),
        );
    }
}

fn monitor_status_changes(before: &PgRow, after: &PgRow, said: &mut Said) {
    let relation = "changeMonitorStatusTo";
    let (was, is) = (related(before, relation), related(after, relation));
    if let (Some((old, from)), Some((new, to))) = (was.first(), is.first()) {
        if !old.eq_ignore_ascii_case(new) {
            let moved = FeedMarkdown::template(
                &["- **From** ", " to ", ""],
                &[MarkdownArg::Text(from), MarkdownArg::Text(to)],
            );
            said.add(
                WorkspaceUpdateKind::Edits,
                section("🔄 Monitor Status Changed", MarkdownArg::Markdown(&moved)),
            );
        }
    }
}

/// A custom field the project has: its name and its type.
type CustomField = (String, String);

/// Whether a custom field's value says nothing (`isCustomFieldValueEmpty`).
fn is_empty_value(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.trim().is_empty(),
        Value::Array(values) => values.iter().all(is_empty_value),
        _ => false,
    }
}

/// A custom field's value as plain words (`customFieldValueToText`).
pub fn value_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Array(values) => values
            .iter()
            .filter(|value| !is_empty_value(value))
            .map(value_text)
            .collect::<Vec<_>>()
            .join(", "),
        // An attached file, by its name.
        Value::Object(file) if file.contains_key("fileId") => file
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .or_else(|| file.get("fileId").and_then(Value::as_str))
            .unwrap_or_default()
            .to_string(),
        other => js::to_string(other),
    }
}

/// A custom field's value as its entry shows it, on one line (`toReadableValue`).
fn readable(field_type: Option<&str>, value: &Value) -> String {
    let text = match field_type {
        Some("Boolean") if matches!(value, Value::Bool(true)) => "Yes".to_string(),
        Some("Boolean") => if value == &json!("true") { "Yes" } else { "No" }.to_string(),
        Some("Date") => calendar_day(value).unwrap_or_else(|| value_text(value)),
        Some("DateTime") => moment(value).map_or_else(|| value_text(value), moment_text),
        _ => value_text(value),
    };
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if js::length(&line) <= MAX_CUSTOM_FIELD_LENGTH {
        return line;
    }
    let cut: String = line.chars().take(MAX_CUSTOM_FIELD_LENGTH - 1).collect();
    format!("{}…", cut.trim_end())
}

/// Two values that mean the same of a field (`isSame`).
fn is_same(field_type: Option<&str>, a: &Value, b: &Value) -> bool {
    if is_empty_value(a) || is_empty_value(b) {
        return is_empty_value(a) && is_empty_value(b);
    }
    if a == b {
        return true;
    }
    match (a, b) {
        (Value::Array(a), Value::Array(b)) => {
            let sorted = |of: &[Value]| {
                let mut texts: Vec<String> = of.iter().map(value_text).collect();
                texts.sort();
                texts
            };
            sorted(a) == sorted(b)
        }
        _ => readable(field_type, a) == readable(field_type, b),
    }
}

/// The custom fields a record holds.
fn values_of(row: &PgRow) -> Map<String, Value> {
    row.get("customFields")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

/// The custom fields an edit changed, in the order the project lists them.
fn custom_field_changes(fields: &[CustomField], before: &PgRow, after: &PgRow, said: &mut Said) {
    let (was, is) = (values_of(before), values_of(after));
    let type_of = |name: &str| {
        fields
            .iter()
            .find(|(field, _)| field == name)
            .map(|(_, field_type)| field_type.as_str())
    };
    let mut changed: Vec<&String> = is
        .keys()
        .chain(was.keys().filter(|name| !is.contains_key(*name)))
        .filter(|name| {
            let value = |of: &Map<String, Value>| of.get(*name).cloned().unwrap_or(Value::Null);
            !is_same(type_of(name), &value(&was), &value(&is))
        })
        .collect();
    if changed.is_empty() {
        return;
    }
    changed.sort_by_key(|name| {
        fields
            .iter()
            .position(|(field, _)| field == *name)
            .unwrap_or(usize::MAX)
    });
    let mut lines: Vec<MarkdownText> = changed
        .iter()
        .take(MAX_CUSTOM_FIELDS)
        .map(|name| {
            let value = is
                .get(*name)
                .filter(|value| !is_empty_value(value))
                .map(|value| readable(type_of(name), value))
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| "cleared".to_string());
            FeedMarkdown::template(
                &["**", "**: ", ""],
                &[MarkdownArg::Text(name), MarkdownArg::Text(&value)],
            )
        })
        .collect();
    let more = changed.len().saturating_sub(MAX_CUSTOM_FIELDS);
    if more > 0 {
        lines.push(FeedMarkdown::as_markdown(&format!("and {more} more")));
    }
    let lines: Vec<MarkdownArg<'_>> = lines.iter().map(MarkdownArg::Markdown).collect();
    let list = FeedMarkdown::bullet_list(&lines, None);
    said.add(
        WorkspaceUpdateKind::CustomFields,
        section("📝 Custom Fields", MarkdownArg::Markdown(&list)),
    );
}

/// What an edit changed, section by section, and the updates it is.
#[derive(Debug, Default)]
struct Said {
    sections: EntryText,
    kinds: Vec<WorkspaceUpdateKind>,
}

impl Said {
    fn add(&mut self, kind: WorkspaceUpdateKind, section: String) {
        self.sections.push_str(&section);
        self.add_kind(kind);
    }

    fn add_kind(&mut self, kind: WorkspaceUpdateKind) {
        if !self.kinds.contains(&kind) {
            self.kinds.push(kind);
        }
    }
}

/// The entry of an edit of a `record` that says `markdown` and is kept to its feed; none for a
/// kind whose edits are not told.
pub(crate) fn edited_as(
    record: WorkspaceEventType,
    markdown: &str,
    props: &InteractionProps,
) -> Option<RecordEntry> {
    let edits = edits_of(record)?;
    let entry = RecordEntry::new(edits.entry_type, markdown).color(GRAY_500);
    Some(entry.made_by(None, props))
}

impl RecordFeeds {
    /// What the feed of an incident, an alert, an episode, a maintenance event or a monitor says
    /// an edit changed of it, and its channels hear; none for an edit that changed nothing.
    /// `before` is the record as [`select_to_tell`] read it before the edit. Where `is_late`, others
    /// may have edited it since: what this edit does not write is not told as its own.
    pub(crate) async fn edited_entry(
        &self,
        service: &PgService,
        record: &WorkspaceRecord,
        (written, before): (&PgRow, &PgRow),
        props: &InteractionProps,
        is_late: bool,
    ) -> Result<Option<RecordEntry>, DbError> {
        let (Some(edits), Some(select), Some(table)) = (
            edits_of(record.event_type),
            select_to_tell(record.event_type, written),
            record.event_type.table().and_then(find_table),
        ) else {
            return Ok(None);
        };
        let root = InteractionProps::root();
        let query = Map::from_iter([("_id".to_string(), json!(record.id))]);
        let found = service
            .find_by(table, query, Some(&select), None, 0, 1, &root, false)
            .await?;
        let Some(mut after) = found.rows.into_iter().next() else {
            return Ok(None);
        };
        resolve_written_picked(service, table, edits, written, &mut after, &root).await?;
        let mut before_written = before.clone();
        keep_written(&mut before_written, written);
        let mut after_written = after.clone();
        keep_written(&mut after_written, written);
        let after_full = if is_late { &after_written } else { &after };
        let mut said = Said::default();
        let page = self.link(record);
        text_changes(edits, &page, &before_written, &after_written, &mut said);
        list_changes(edits, &before_written, &after_written, &mut said);
        if let Some(table) = edits.custom_fields {
            if before_written.get("customFields") != after_written.get("customFields") {
                let fields = custom_fields(service, table, &record.project_id).await?;
                custom_field_changes(&fields, &before_written, &after_written, &mut said);
            }
        }
        picked_changes(edits, &before_written, &after_written, &mut said);
        if edits.tells_resources {
            resource_changes(
                self,
                record,
                &before_written,
                &after_written,
                after_full,
                &mut said,
            );
        }
        if edits.tells_monitors {
            monitor_changes(self, record, &before_written, &after_written, &mut said);
        }
        if edits.has_monitor_status {
            monitor_status_changes(&before_written, &after_written, &mut said);
        }
        if said.kinds.is_empty() {
            return Ok(None);
        }
        let user_id = props.user_id.clone().filter(|id| !id.is_empty());
        // A monitor's entries are credited to a person alone: an API key's change has no author
        // (`MonitorFeedService.createMonitorFeedItem`).
        let is_monitor = record.event_type == WorkspaceEventType::Monitor;
        let api_key = if is_monitor {
            FeedApiKeyActor::default()
        } else {
            FeedApiKeyActor::from_props(props)
        };
        let severity = edits
            .severity_entry_type
            .filter(|_| said.kinds == [WorkspaceUpdateKind::SeverityChanges])
            .and_then(|entry_type| severity_entry(entry_type, edits, &after_written));
        let (entry, less_description) = if let Some(entry) = severity {
            (entry, None)
        } else {
            let name = self.name(service, record).await?;
            let has_author = user_id.is_some() || api_key.api_key_id.is_some();
            let opening = (edits.opening)(&name, has_author);
            let text = said.sections.after(opening.as_str());
            let entry = RecordEntry::new(edits.entry_type, text.markdown).color(GRAY_500);
            (entry, text.less_description)
        };
        let mut entry = entry.made_by_actor(user_id, api_key);
        if edits.is_posted {
            entry = entry
                .posted_with_author()
                .with_less_description(less_description);
            // A monitor's rules choose no updates: its entries go wherever its messages go.
            if !is_monitor {
                entry = entry.as_updates(said.kinds);
            }
        }
        Ok(Some(entry))
    }
}

/// `**📘 Postmortem Note updated for [Incident INC-7](…)**`, and a link to the postmortem.
fn postmortem_note(name: &RecordName, has_note: bool) -> String {
    let postmortem = format!("{}/postmortem", name.link);
    let literals = if has_note {
        [
            "**📘 Postmortem Note updated for ",
            "**\n\n[View postmortem](",
            ")",
        ]
    } else {
        [
            "**📘 Postmortem Note cleared for ",
            "**\n\nThe postmortem has no note now. [View postmortem](",
            ")",
        ]
    };
    FeedMarkdown::template(
        &literals,
        &[
            MarkdownArg::Markdown(&name.markdown()),
            MarkdownArg::Text(&postmortem),
        ],
    )
    .into_string()
}

impl RecordFeeds {
    /// What an incident's feed says, and its channels hear, of a postmortem note that is another
    /// than before, or is gone (`writePostmortemNoteFeedItem`).
    pub(crate) async fn postmortem_note_entry(
        &self,
        service: &PgService,
        incident: &WorkspaceRecord,
        has_note: bool,
        props: &InteractionProps,
    ) -> Result<RecordEntry, DbError> {
        let name = self.name(service, incident).await?;
        let entry = RecordEntry::new("PostmortemNote", postmortem_note(&name, has_note));
        Ok(entry.color(BLUE_500).made_by(None, props).posted())
    }
}

async fn custom_fields(
    service: &PgService,
    table: &str,
    project_id: &str,
) -> Result<Vec<CustomField>, DbError> {
    let Some(table) = find_table(table) else {
        return Ok(Vec::new());
    };
    let found = service
        .find_by(
            table,
            Map::from_iter([("projectId".to_string(), json!(project_id))]),
            Some(&columns(&["name", "customFieldType"])),
            Some(&Map::from_iter([("name".to_string(), json!("ASC"))])),
            0,
            LIMIT_MAX,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(found
        .rows
        .iter()
        .filter_map(|field| {
            Some((
                text_of(field, "name")?.to_string(),
                text_of(field, "customFieldType")
                    .unwrap_or_default()
                    .to_string(),
            ))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DashboardUrl;

    const PAGE: &str = "https://ou.test/dashboard/p/incidents/i";

    fn row(row: Value) -> PgRow {
        row.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn an_edit_says_each_thing_that_is_another_than_before() {
        let before = row(json!({
            "title": "Checkout slow", "description": "p99 up", "rootCause": null,
            "labels": [{ "_id": "L1", "name": "eu" }],
            "incidentSeverity": { "_id": "s2", "name": "Major" },
            "monitors": [{ "_id": "m1", "name": "API" }],
        }));
        let after = row(json!({
            "title": "Checkout *down*", "description": "p99 up\r\n", "rootCause": "A **deploy**",
            "labels": [{ "_id": "l1", "name": "eu" }, { "_id": "l2", "name": "Checkout" }],
            "incidentSeverity": { "_id": "s1", "name": "Critical" },
            "monitors": [{ "_id": "m2", "name": "Web" }],
        }));
        let mut said = Said::default();
        text_changes(&INCIDENT, PAGE, &before, &after, &mut said);
        list_changes(&INCIDENT, &before, &after, &mut said);
        picked_changes(&INCIDENT, &before, &after, &mut said);
        let feeds = RecordFeeds {
            dashboard_url: DashboardUrl::new(true, "ou.test"),
            ..RecordFeeds::default()
        };
        let record = WorkspaceRecord::new("p", WorkspaceEventType::Incident, "i");
        monitor_changes(&feeds, &record, &before, &after, &mut said);
        assert_eq!(
            said.sections.markdown,
            "\n\n**Title**:\n\nCheckout \\*down\\*\
             \n\n**📄 Root Cause**:\n\nA **deploy**\
             \n\n**🏷️ Labels**:\n\n- Checkout\n- eu\
             \n\n**⚠️ Incident Severity**:\n\nCritical\
             \n\n**🗑️ Monitors Removed**:\n\n- [API](https://ou.test/dashboard/p/monitors/m1)\
             \n\n**🌎 Monitors Added**:\n\n- [Web](https://ou.test/dashboard/p/monitors/m2)"
        );
        assert_eq!(
            said.kinds,
            [
                WorkspaceUpdateKind::Edits,
                WorkspaceUpdateKind::SeverityChanges
            ]
        );
    }

    #[test]
    fn an_edit_of_a_description_is_said_with_as_much_of_it_as_a_rule_asks_for() {
        let changed = |edits: &Edits, description: &str| {
            let before = row(json!({ "title": "Slow", "description": "p99 up" }));
            let after = row(json!({ "title": "Down", "description": description }));
            let mut said = Said::default();
            text_changes(edits, PAGE, &before, &after, &mut said);
            assert_eq!(said.kinds, [WorkspaceUpdateKind::Edits]);
            said.sections.after("✏️ Updated.")
        };
        let title = "✏️ Updated.\n\n**Title**:\n\nDown";
        let said = changed(&INCIDENT, "1\n2\n3\n4\n5\n**6**");
        assert_eq!(
            said.markdown,
            format!("{title}\n\n**Incident Description**:\n\n1\n2\n3\n4\n5\n**6**")
        );
        assert_eq!(
            said.less_description,
            Some(LessDescription {
                first_lines: format!(
                    "{title}\n\n**Incident Description**:\n\n1\n2\n3\n4\n5\n\n\
                     [Read the full description]({PAGE})"
                ),
                none: format!("{title}\n\n**Incident Description** changed."),
            })
        );
        // A short one is all there, and one that was emptied is said to be.
        let short = changed(&ALERT, "Up again").less_description;
        assert_eq!(
            short.map(|less| less.first_lines),
            Some(format!("{title}\n\n**Alert Description**:\n\nUp again"))
        );
        let emptied = changed(&ALERT, " ");
        assert_eq!(
            emptied.markdown,
            format!("{title}\n\n**Alert Description**:\n\nNo description provided.")
        );
        assert_eq!(emptied.less_description, None);
    }

    #[test]
    fn a_new_severity_of_an_episode_is_named_in_its_color() {
        let said = "Episode severity changed to **Sev \\*1\\***";
        for (color, expected) in [(json!("#ff0000"), "#ff0000"), (Value::Null, YELLOW_500)] {
            let after = row(json!({
                "alertSeverity": { "_id": "s1", "name": "Sev *1*", "color": color },
            }));
            let entry = severity_entry("SeverityChanged", &ALERT_EPISODE, &after);
            let expected = RecordEntry::new("SeverityChanged", said).color(expected);
            assert_eq!(entry, Some(expected));
        }
        let entry = severity_entry("SeverityChanged", &ALERT_EPISODE, &PgRow::new());
        assert_eq!(entry, None);
    }

    #[test]
    fn custom_fields_are_named_in_the_projects_order_with_what_they_hold_now() {
        let fields = [("Impact", "Boolean"), ("Due", "Date"), ("Team", "Text")]
            .map(|(name, of)| (name.to_string(), of.to_string()));
        let mut said = Said::default();
        custom_field_changes(
            &fields,
            &row(
                json!({ "customFields": { "Team": "SRE", "Due": "2026-12-01", "Same": ["a", "b"] } }),
            ),
            &row(json!({ "customFields": {
                "Team": null, "Due": "2026-12-24T23:00:00.000Z", "Impact": true, "Same": ["b", "a"],
            } })),
            &mut said,
        );
        assert_eq!(
            said.sections.markdown,
            "\n\n**📝 Custom Fields**:\n\n- **Impact**: Yes\n- **Due**: 2026-12-25\n- **Team**: cleared"
        );
        assert_eq!(said.kinds, [WorkspaceUpdateKind::CustomFields]);
    }

    #[test]
    fn a_monitor_s_edit_says_its_name_and_description_as_typed_and_its_labels() {
        let before = row(json!({
            "name": "API", "description": "Checks the API", "labels": [],
            "customFields": { "Team": "SRE" },
        }));
        let after = row(json!({
            "name": "API *v2*", "description": "Checks\r\nthe *API*",
            "labels": [{ "_id": "l1", "name": "eu" }], "customFields": { "Team": "Web" },
        }));
        let mut said = Said::default();
        text_changes(&MONITOR, PAGE, &before, &after, &mut said);
        list_changes(&MONITOR, &before, &after, &mut said);
        assert_eq!(
            said.sections.markdown,
            "\n\n**Name**:\n\nAPI \\*v2\\*\
             \n\n**Monitor Description**:\n\nChecks\nthe \\*API\\*\
             \n\n**🏷️ Labels**:\n\n- eu"
        );
        assert_eq!(said.kinds, [WorkspaceUpdateKind::Edits]);
        let mut emptied = Said::default();
        let empty = row(json!({ "name": "" }));
        text_changes(&MONITOR, PAGE, &after, &empty, &mut emptied);
        assert_eq!(
            emptied.sections.markdown,
            "\n\n**Name**:\n\nNo name provided.\n\n**Monitor Description**:\n\nNo description provided."
        );
    }

    #[test]
    fn a_monitor_s_entry_opens_with_its_name_linked() {
        let name = RecordName::new(
            "Monitor",
            "API [eu]",
            "https://ou.test/dashboard/p/monitors/m",
        );
        assert_eq!(
            monitor_opening(&name, true).as_str(),
            "✏️ Updated Monitor **[API \\[eu\\]](https://ou.test/dashboard/p/monitors/m)**."
        );
        assert_eq!(
            monitor_opening(&name, false).as_str(),
            "Monitor **[API \\[eu\\]](https://ou.test/dashboard/p/monitors/m) was updated.**"
        );
        let incident = RecordName::new(
            "Incident",
            "INC-7",
            "https://ou.test/dashboard/p/incidents/i",
        );
        assert_eq!(
            record_opening(&incident, false).as_str(),
            "**[Incident INC-7](https://ou.test/dashboard/p/incidents/i) was updated.**"
        );
    }

    #[test]
    fn a_maintenance_event_s_edit_says_its_times_reminders_lists_and_what_it_affects() {
        let reminder = |unit: &str, count: i64| {
            json!({ "_type": "Recurring", "value": {
                "intervalType": unit,
                "intervalCount": { "_type": "PositiveNumber", "value": count },
            } })
        };
        let before = row(json!({
            "startsAt": "2026-12-24T14:00:00.000Z",
            "publishOnStatusPageAt": "2026-12-24T09:00:00.000Z",
            "sendSubscriberNotificationsOnBeforeTheEvent": [reminder("Hour", 2), reminder("Day", 1)],
            "statusPages": [{ "_id": "s1", "name": "Public" }],
            "hosts": [{ "_id": "h1", "name": "web-01", "projectId": "p" }],
            "changeMonitorStatusTo": { "_id": "m1", "name": "Degraded" },
        }));
        let feeds = RecordFeeds {
            dashboard_url: DashboardUrl::new(true, "ou.test"),
            ..RecordFeeds::default()
        };
        let record = WorkspaceRecord::new("p", WorkspaceEventType::ScheduledMaintenance, "e");
        let told = |after: &PgRow| {
            let mut said = Said::default();
            text_changes(&MAINTENANCE, PAGE, &before, after, &mut said);
            list_changes(&MAINTENANCE, &before, after, &mut said);
            picked_changes(&MAINTENANCE, &before, after, &mut said);
            resource_changes(&feeds, &record, &before, after, after, &mut said);
            said.sections.markdown
        };

        let mut same = before.clone();
        same.insert(
            "startsAt".to_string(),
            json!({ "_type": "DateTime", "value": "2026-12-24T16:00:00+02:00" }),
        );
        same.insert(
            "sendSubscriberNotificationsOnBeforeTheEvent".to_string(),
            json!([reminder("Day", 1), reminder("Hour", 2), reminder("Day", 1)]),
        );
        assert_eq!(told(&same), "");

        let reminders = [reminder("Day", 2), reminder("Week", 1), reminder("Day", 3)];
        assert_eq!(
            told(&row(json!({
                "startsAt": "2026-12-24T14:30:00.000Z",
                "sendSubscriberNotificationsOnBeforeTheEvent": reminders,
                "statusPages": [{ "_id": "s2", "name": "Internal" }, { "_id": "S1", "name": "Public" }],
                "services": [{ "_id": "v1", "name": "Checkout", "projectId": "p" }],
            }))),
            "\n\n**Starts At**:\n\nDec 24, 2026, 2:30 PM UTC\
             \n\n**Publish on Status Page At**:\n\nCleared, so it is published right away.\
             \n\n**Notify Subscribers Before Event Starts**:\n\n- 1 Week\n- 3 Days\n- 2 Days\
             \n\n**Shown on Status Pages**:\n\n- Internal\n- Public\
             \n\n**Change Monitor Status to**:\n\nMonitors keep their status.\
             \n\n**Resources Affected**:\n\n- [Service Checkout](https://ou.test/dashboard/p/service/v1)"
        );

        let event = WorkspaceEventType::ScheduledMaintenance;
        assert_eq!(
            select_to_tell(event, &row(json!({ "enableReminders": true }))),
            None
        );
        let select = select_to_tell(event, &row(json!({ "hosts": [] }))).unwrap_or_default();
        for column in [
            "startsAt",
            "statusPages",
            "hosts",
            "cloudResources",
            "labels",
        ] {
            assert!(select.contains_key(column), "{column}");
        }
    }

    #[test]
    fn a_monitor_s_edit_reads_its_texts_and_labels_alone() {
        let monitor = WorkspaceEventType::Monitor;
        assert_eq!(
            select_to_tell(monitor, &row(json!({ "customFields": {} }))),
            None
        );
        assert_eq!(
            select_to_tell(monitor, &row(json!({ "monitorSteps": {} }))),
            None
        );
        let select = select_to_tell(monitor, &row(json!({ "labels": [] }))).unwrap_or_default();
        let mut read: Vec<&str> = select.keys().map(String::as_str).collect();
        read.sort_unstable();
        assert_eq!(read, ["_id", "description", "labels", "name", "projectId"]);
    }

    #[test]
    fn only_what_an_entry_tells_of_is_read() {
        let written = row(json!({ "enableReminders": false }));
        assert_eq!(select_to_tell(WorkspaceEventType::Incident, &written), None);
        let written = row(json!({ "incidentSeverityId": "s" }));
        let select = select_to_tell(WorkspaceEventType::Incident, &written).unwrap_or_default();
        for column in [
            "title",
            "labels",
            "monitors",
            "incidentSeverity",
            "postmortemStatus",
            "changeMonitorStatusTo",
        ] {
            assert!(select.contains_key(column), "{column}");
        }
        let title = row(json!({ "title": "x" }));
        let select = select_to_tell(WorkspaceEventType::Alert, &title).unwrap_or_default();
        assert!(select.contains_key("alertSeverity") && !select.contains_key("postmortemStatus"));
        assert_eq!(select["alertSeverity"].get("color"), None);
        for (episode, severity, has_postmortem) in [
            (
                WorkspaceEventType::IncidentEpisode,
                "incidentSeverity",
                true,
            ),
            (WorkspaceEventType::AlertEpisode, "alertSeverity", false),
        ] {
            let select = select_to_tell(episode, &title).unwrap_or_default();
            assert_eq!(select[severity]["color"], json!(true));
            assert_eq!(select.contains_key("postmortemNote"), has_postmortem);
            assert!(!select.contains_key("monitors") && !select.contains_key("customFields"));
        }
        assert_eq!(
            select_to_tell(WorkspaceEventType::OnCallDutyPolicy, &title),
            None
        );
    }

    #[test]
    fn custom_fields_monitor_status_values_and_postmortem_note_formatting_cover_edges() {
        assert_eq!(texts("Desc").len(), 4);

        let mut said = Said::default();
        monitor_status_changes(
            &row(json!({ "changeMonitorStatusTo": { "_id": "s1", "name": "Operational" } })),
            &row(json!({ "changeMonitorStatusTo": { "_id": "s2", "name": "Degraded" } })),
            &mut said,
        );
        assert!(said.sections.markdown.contains("Monitor Status Changed"));

        assert_eq!(value_text(&Value::Null), "");
        assert_eq!(value_text(&json!(["a", "", "b"])), "a, b");
        assert_eq!(
            value_text(&json!({ "fileId": "f1", "name": "report.pdf" })),
            "report.pdf"
        );
        assert_eq!(value_text(&json!({ "fileId": "f2", "name": "  " })), "f2");
        assert_eq!(value_text(&json!(42)), "42");

        assert_eq!(readable(Some("Boolean"), &json!(true)), "Yes");
        assert_eq!(readable(Some("Boolean"), &json!("true")), "Yes");
        assert_eq!(readable(Some("Boolean"), &json!(false)), "No");
        assert_eq!(readable(Some("Date"), &json!("not-a-date")), "not-a-date");
        assert!(readable(Some("DateTime"), &json!("2026-04-20T12:30:00Z")).contains("UTC"));
        assert_eq!(readable(Some("DateTime"), &json!("bad-dt")), "bad-dt");
        let long_text = "z".repeat(MAX_CUSTOM_FIELD_LENGTH + 20);
        assert!(readable(None, &json!(long_text)).ends_with('…'));

        assert!(is_same(None, &json!("x"), &json!("x")));

        let fields: Vec<CustomField> = (0..8)
            .map(|i| (format!("f{i}"), "Text".to_string()))
            .collect();
        let mut no_diff = Said::default();
        let same_row = row(json!({ "customFields": { "f0": "a" } }));
        custom_field_changes(&fields, &same_row, &same_row, &mut no_diff);
        assert!(no_diff.sections.markdown.is_empty());

        let mut after_map = Map::new();
        for i in 0..(MAX_CUSTOM_FIELDS + 3) {
            after_map.insert(format!("f{i}"), json!(format!("v{i}")));
        }
        let mut many_diff = Said::default();
        custom_field_changes(
            &fields,
            &row(json!({ "customFields": {} })),
            &row(json!({ "customFields": Value::Object(after_map) })),
            &mut many_diff,
        );
        assert!(many_diff.sections.markdown.contains("more"));

        let rec = RecordName::new("Incident", "#7", "https://ou.test/i");
        assert!(postmortem_note(&rec, true).contains("updated"));
        assert!(postmortem_note(&rec, false).contains("cleared"));
    }

    #[test]
    fn carried_written_keeps_picked_ids_and_omits_other_column_values() {
        let sev_id = "11111111-2222-3333-4444-555555555555";
        let carried = carried_written(
            WorkspaceEventType::AlertEpisode,
            &row(json!({
                "title": "Very long title",
                "alertSeverityId": sev_id,
                "description": "Large markdown body",
            })),
        );
        assert_eq!(
            carried,
            row(json!({
                "title": null,
                "alertSeverityId": sev_id,
                "description": null,
            }))
        );

        let cleared = carried_written(
            WorkspaceEventType::ScheduledMaintenance,
            &row(json!({
                "changeMonitorStatusToId": null,
                "title": "Window",
            })),
        );
        assert_eq!(
            cleared,
            row(json!({
                "changeMonitorStatusToId": "",
                "title": null,
            }))
        );
        assert_eq!(
            written_picked_id(&cleared, &MAINTENANCE.picked[0]),
            Some(None)
        );
        assert_eq!(
            written_picked_id(
                &row(json!({ "changeMonitorStatusToId": null })),
                &MAINTENANCE.picked[0]
            ),
            None
        );
        assert_eq!(
            written_picked_id(&carried, &ALERT_EPISODE.picked[0]),
            Some(Some(sev_id.to_string()))
        );
    }
}
