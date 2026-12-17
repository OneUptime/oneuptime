//! What an edit changed of an incident or an alert, as one entry of its feed that its Slack,
//! Microsoft Teams, Mattermost and Matrix channels hear (the end of Node's
//! `IncidentService.onUpdateSuccess` and `AlertService.onUpdateSuccess`, with `EventFieldChange`
//! and `CustomFieldFeedChange`): a section for each thing that is another than before, and the
//! updates those are, for the rules that choose them. An edit that changes nothing says nothing.

use crate::feed::{columns, text_of, BLUE_500, GRAY_500};
use crate::incident_feed::FeedApiKeyActor;
use crate::js;
use crate::record_entries::{RecordEntry, RecordFeeds, RecordName};
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord, WorkspaceUpdateKind};
use ou_db_pg::{find_table, DbError, InteractionProps, PgRow, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_wire::LIMIT_MAX;
use serde_json::{json, Map, Value};

/// The most custom fields an entry names, and the longest value it shows of one.
const MAX_CUSTOM_FIELDS: usize = 20;
const MAX_CUSTOM_FIELD_LENGTH: usize = 200;

/// A text column of a record: what its section is headed, and what it says when it is emptied.
struct TextColumn {
    column: &'static str,
    heading: &'static str,
    when_empty: &'static str,
    is_markdown: bool,
}

/// A record's one related record of a list of the project's: its severity, its postmortem status.
struct Picked {
    /// The column that names it, and the relation.
    column: &'static str,
    relation: &'static str,
    heading: &'static str,
    kind: WorkspaceUpdateKind,
}

/// What an edit of a kind of record can change.
struct Edits {
    entry_type: &'static str,
    custom_fields: &'static str,
    texts: [TextColumn; 4],
    picked: &'static [Picked],
    has_monitor_status: bool,
}

const fn texts(description: &'static str) -> [TextColumn; 4] {
    [
        TextColumn {
            column: "title",
            heading: "Title",
            when_empty: "No title provided.",
            is_markdown: false,
        },
        TextColumn {
            column: "rootCause",
            heading: "📄 Root Cause",
            when_empty: "Root cause removed.",
            is_markdown: true,
        },
        TextColumn {
            column: "description",
            heading: description,
            when_empty: "No description provided.",
            is_markdown: true,
        },
        TextColumn {
            column: "remediationNotes",
            heading: "🎯 Remediation Notes",
            when_empty: "Remediation notes removed.",
            is_markdown: true,
        },
    ]
}

const INCIDENT: Edits = Edits {
    entry_type: "IncidentUpdated",
    custom_fields: "IncidentCustomField",
    texts: texts("Incident Description"),
    picked: &[
        Picked {
            column: "postmortemStatusId",
            relation: "postmortemStatus",
            heading: "📘 Postmortem Status",
            kind: WorkspaceUpdateKind::Postmortem,
        },
        Picked {
            column: "incidentSeverityId",
            relation: "incidentSeverity",
            heading: "⚠️ Incident Severity",
            kind: WorkspaceUpdateKind::SeverityChanges,
        },
    ],
    has_monitor_status: true,
};

const ALERT: Edits = Edits {
    entry_type: "AlertUpdated",
    custom_fields: "AlertCustomField",
    texts: texts("Alert Description"),
    picked: &[Picked {
        column: "alertSeverityId",
        relation: "alertSeverity",
        heading: "⚠️ Alert Severity",
        kind: WorkspaceUpdateKind::SeverityChanges,
    }],
    has_monitor_status: false,
};

const fn edits_of(record: WorkspaceEventType) -> Option<&'static Edits> {
    match record {
        WorkspaceEventType::Incident => Some(&INCIDENT),
        WorkspaceEventType::Alert => Some(&ALERT),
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
        || matches!(column, "labels" | "customFields" | "monitors" | "monitor")
        || edits.has_monitor_status
            && matches!(column, "changeMonitorStatusToId" | "changeMonitorStatusTo")
}

/// What to read of a record before an edit and after it, to tell what the edit changed; none when
/// `written` changes nothing that is told.
pub fn select_to_tell(record: WorkspaceEventType, written: &PgRow) -> Option<Map<String, Value>> {
    let edits = edits_of(record)?;
    let table = record.table().and_then(find_table)?;
    if !written.keys().any(|column| is_told(edits, column)) {
        return None;
    }
    let mut select = columns(&["_id", "projectId", "customFields"]);
    for text in &edits.texts {
        select.insert(text.column.to_string(), json!(true));
    }
    let mut relations: Vec<&str> = vec!["labels", "monitors", "monitor"];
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
    Some(select)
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

fn text_changes(edits: &Edits, before: &PgRow, after: &PgRow, said: &mut Said) {
    for text in &edits.texts {
        let read = |row: &PgRow| {
            let value = text_of(row, text.column).unwrap_or_default();
            value.replace("\r\n", "\n").trim().to_string()
        };
        let now = read(after);
        if now == read(before) {
            continue;
        }
        let markdown = FeedMarkdown::as_markdown(&now);
        said.add(
            WorkspaceUpdateKind::Edits,
            section(
                text.heading,
                if now.is_empty() {
                    MarkdownArg::Text(text.when_empty)
                } else if text.is_markdown {
                    MarkdownArg::Markdown(&markdown)
                } else {
                    MarkdownArg::Text(&now)
                },
            ),
        );
    }
}

fn label_changes(before: &PgRow, after: &PgRow, said: &mut Said) {
    let (before, after) = (related(before, "labels"), related(after, "labels"));
    if more_of(&before, &after).is_empty() && more_of(&after, &before).is_empty() {
        return;
    }
    let mut names: Vec<&str> = after.iter().map(|(_, name)| *name).collect();
    names.sort_by_key(|name| name.to_lowercase());
    let names: Vec<MarkdownArg<'_>> = names.into_iter().map(MarkdownArg::Text).collect();
    let list = FeedMarkdown::bullet_list(&names, Some("All labels removed."));
    said.add(
        WorkspaceUpdateKind::Edits,
        section("🏷️ Labels", MarkdownArg::Markdown(&list)),
    );
}

fn picked_changes(edits: &Edits, before: &PgRow, after: &PgRow, said: &mut Said) {
    for picked in edits.picked {
        let was = related(before, picked.relation);
        for (_, name) in more_of(&related(after, picked.relation), &was) {
            said.add(
                picked.kind,
                section(picked.heading, MarkdownArg::Text(name)),
            );
        }
    }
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
fn value_text(value: &Value) -> String {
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

fn moment(value: &Value) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value.as_str()?.trim())
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

/// The day a date field holds (`formatCustomFieldCalendarDate`): the one written, or of the moment
/// a browser wrote for the start of one in its own time zone.
fn calendar_day(value: &Value) -> String {
    let text = value.as_str().map(str::trim).unwrap_or_default();
    if let Some(at) = moment(value) {
        return (at + Duration::hours(13)).format("%Y-%m-%d").to_string();
    }
    let day = text.get(..10).unwrap_or(text);
    if chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").is_ok() {
        day.to_string()
    } else {
        value_text(value)
    }
}

/// A custom field's value as its entry shows it, on one line (`toReadableValue`).
fn readable(field_type: Option<&str>, value: &Value) -> String {
    let text = match field_type {
        Some("Boolean") if matches!(value, Value::Bool(true)) => "Yes".to_string(),
        Some("Boolean") => if value == &json!("true") { "Yes" } else { "No" }.to_string(),
        Some("Date") => calendar_day(value),
        Some("DateTime") => moment(value).map_or_else(
            || value_text(value),
            |at| at.format("%b %d %Y, %H:%M UTC").to_string(),
        ),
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
    sections: String,
    kinds: Vec<WorkspaceUpdateKind>,
}

impl Said {
    fn add(&mut self, kind: WorkspaceUpdateKind, section: String) {
        self.sections.push_str(&section);
        if !self.kinds.contains(&kind) {
            self.kinds.push(kind);
        }
    }
}

impl RecordFeeds {
    /// Writes in an incident's or an alert's feed what an edit changed of it, and posts it in its
    /// channels. `before` is the record as [`select_to_tell`] read it before the edit.
    pub async fn tell_edited(
        &self,
        service: &PgService,
        record: &WorkspaceRecord,
        written: &PgRow,
        before: &PgRow,
        props: &InteractionProps,
    ) {
        if let Err(error) = self
            .try_tell_edited(service, record, written, before, props)
            .await
        {
            tracing::error!(
                record_id = %record.id,
                event_type = record.event_type.as_str(),
                error = %error,
                "what an edit changed could not be written in its record's feed"
            );
        }
    }

    async fn try_tell_edited(
        &self,
        service: &PgService,
        record: &WorkspaceRecord,
        written: &PgRow,
        before: &PgRow,
        props: &InteractionProps,
    ) -> Result<(), DbError> {
        let (Some(edits), Some(select), Some(table)) = (
            edits_of(record.event_type),
            select_to_tell(record.event_type, written),
            record.event_type.table().and_then(find_table),
        ) else {
            return Ok(());
        };
        let root = InteractionProps::root();
        let query = Map::from_iter([("_id".to_string(), json!(record.id))]);
        let found = service
            .find_by(table, query, Some(&select), None, 0, 1, &root, false)
            .await?;
        let Some(after) = found.rows.first() else {
            return Ok(());
        };
        let mut said = Said::default();
        text_changes(edits, before, after, &mut said);
        label_changes(before, after, &mut said);
        if before.get("customFields") != after.get("customFields") {
            let fields = custom_fields(service, edits, &record.project_id).await?;
            custom_field_changes(&fields, before, after, &mut said);
        }
        picked_changes(edits, before, after, &mut said);
        monitor_changes(self, record, before, after, &mut said);
        if edits.has_monitor_status {
            monitor_status_changes(before, after, &mut said);
        }
        if said.kinds.is_empty() {
            return Ok(());
        }
        let name = self.name(service, record).await?.markdown();
        let has_author = props.user_id.as_deref().is_some_and(|id| !id.is_empty())
            || FeedApiKeyActor::from_props(props).api_key_id.is_some();
        let opening = if has_author {
            FeedMarkdown::template(&["✏️ Updated ", "."], &[MarkdownArg::Markdown(&name)])
        } else {
            FeedMarkdown::template(&["**", " was updated.**"], &[MarkdownArg::Markdown(&name)])
        };
        let entry = RecordEntry::new(edits.entry_type, format!("{opening}{}", said.sections))
            .color(GRAY_500)
            .made_by(None, props)
            .posted_with_author()
            .as_updates(said.kinds);
        self.write(service, record, entry).await;
        Ok(())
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
    /// Writes in an incident's feed that its postmortem note is another than before, and posts it
    /// in its channels (`writePostmortemNoteFeedItem`).
    pub async fn tell_postmortem_note(
        &self,
        service: &PgService,
        incident: &WorkspaceRecord,
        note: &str,
        props: &InteractionProps,
    ) {
        match self.name(service, incident).await {
            Ok(name) => {
                let said = postmortem_note(&name, !note.trim().is_empty());
                let entry = RecordEntry::new("PostmortemNote", said)
                    .color(BLUE_500)
                    .made_by(None, props)
                    .posted();
                self.write(service, incident, entry).await;
            }
            Err(error) => tracing::error!(
                incident_id = %incident.id,
                error = %error,
                "that a postmortem note changed could not be written in its incident's feed"
            ),
        }
    }
}

async fn custom_fields(
    service: &PgService,
    edits: &Edits,
    project_id: &str,
) -> Result<Vec<CustomField>, DbError> {
    let Some(table) = find_table(edits.custom_fields) else {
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
        text_changes(&INCIDENT, &before, &after, &mut said);
        label_changes(&before, &after, &mut said);
        picked_changes(&INCIDENT, &before, &after, &mut said);
        let feeds = RecordFeeds {
            dashboard_url: DashboardUrl::new(true, "ou.test"),
            ..RecordFeeds::default()
        };
        let record = WorkspaceRecord::new("p", WorkspaceEventType::Incident, "i");
        monitor_changes(&feeds, &record, &before, &after, &mut said);
        assert_eq!(
            said.sections,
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
            said.sections,
            "\n\n**📝 Custom Fields**:\n\n- **Impact**: Yes\n- **Due**: 2026-12-25\n- **Team**: cleared"
        );
        assert_eq!(said.kinds, [WorkspaceUpdateKind::CustomFields]);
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
        let select = select_to_tell(WorkspaceEventType::Alert, &row(json!({ "title": "x" })))
            .unwrap_or_default();
        assert!(select.contains_key("alertSeverity") && !select.contains_key("postmortemStatus"));
        assert_eq!(
            select_to_tell(
                WorkspaceEventType::AlertEpisode,
                &row(json!({ "title": "x" }))
            ),
            None
        );
    }
}
