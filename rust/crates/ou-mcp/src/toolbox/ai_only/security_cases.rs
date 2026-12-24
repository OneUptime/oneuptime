//! Security cases and the playbooks that can be run on them
//! (`Common/Server/Utils/AI/Toolbox/SecurityCaseTools.ts`).

use std::collections::HashMap;

use ou_ai::playbook_steps_in_words;
use ou_ai::read_widgets::{Column, ReadCard, ReadWidget, Shown};
use ou_ai::setup_actions::words::{list, term, text as said, PluralTemplate, Sentence};
use ou_db_pg::PgRow;
use ou_model_hooks::state_order::{
    reached_built_in, to_state_list_row, StateListRow, SECURITY_CASE_STATUS,
};
use serde_json::{json, Map, Value};

use super::super::args::Args;
use super::super::citation::CitationTarget;
use super::super::error::ToolError;
use super::super::read::{
    any_of, contains, moment_text, object, part, plain, text, value_of, Page, Reader,
};
use super::super::serialize::{serialize_rows, Row, Serialized, KEEP_OBSERVABLES};
use super::super::shown::{cells_with, counted, figure, named};
use super::super::ToolOutput;
use crate::caller::parse_node_uuid;

/// The most detections of a case one answer tells.
const MAX_DETECTIONS: u32 = 20;
/// More statuses, or priorities, than a project has.
const MOST_VALUES: u32 = 200;
/// The mark of the status that closes a case, whatever the project calls it.
const CLOSED: &str = "isClosedStatus";
/// How many detections a case has (`AI_TOOL_CITATION_PLURALS.detections`).
const DETECTIONS: PluralTemplate = PluralTemplate {
    one: "{{count}} detection",
    other: "{{count}} detections",
};
/// What OneUptime AI makes of a case, as its page says it (`AI_READ_SECURITY_VERDICTS`).
const AI_VERDICTS: [(&str, &str); 4] = [
    ("Likely Malicious", "Likely Malicious"),
    ("Likely Benign", "Likely Benign"),
    ("Likely False Positive", "Likely False Positive"),
    ("Inconclusive", "Inconclusive"),
];
/// What a case can be about (`SecurityEntityType`), the last for what is none of the others.
const ENTITY_KINDS: [&str; 10] = [
    "User",
    "Host",
    "IP Address",
    "Domain",
    "URL",
    "File Hash",
    "Process",
    "Data Store",
    "Container",
    OTHER_KIND,
];
const OTHER_KIND: &str = "Other";

/// Which cases a list is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Which {
    Open,
    Closed,
    All,
}

impl Which {
    const ALL: [Self; 3] = [Self::Open, Self::Closed, Self::All];

    const fn word(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Closed => "closed",
            Self::All => "all",
        }
    }

    /// The ones asked for; the open ones when nothing is said.
    fn asked(args: &Args<'_>) -> Result<Self, ToolError> {
        let Some(asked) = args.string("status") else {
            return Ok(Self::Open);
        };
        Self::ALL
            .into_iter()
            .find(|which| which.word().eq_ignore_ascii_case(asked))
            .ok_or_else(|| {
                let words = Self::ALL.map(Self::word).join(", ");
                ToolError::bad_data(format!("status must be one of: {words}."))
            })
    }

    /// The list as it is cited: `count` of them, all about `entity` when one is asked about.
    fn label(self, entity: Option<&str>, count: u64) -> Sentence {
        let mut values = vec![("count", figure(count))];
        values.extend(entity.map(|entity| ("entity", said(entity))));
        let template = match (self, entity.is_some()) {
            (Self::Open, false) => "Security cases (open) - {{count}} found",
            (Self::Open, true) => "Security cases (open, about {{entity}}) - {{count}} found",
            (Self::Closed, false) => "Security cases (closed) - {{count}} found",
            (Self::Closed, true) => "Security cases (closed, about {{entity}}) - {{count}} found",
            (Self::All, false) => "Security cases (all) - {{count}} found",
            (Self::All, true) => "Security cases (all, about {{entity}}) - {{count}} found",
        };
        Sentence::of(template, values)
    }
}

/// What the project calls the statuses and priorities of its cases, and which statuses close one.
/// Read as OneUptime itself: a case says both on its page to everybody who may read it.
struct CaseValues {
    statuses: Vec<StateListRow>,
    /// Each status's own colour, by its id.
    colors: HashMap<String, String>,
    priorities: HashMap<String, String>,
}

impl CaseValues {
    async fn of_the_project(read: Reader<'_>) -> Result<Self, ToolError> {
        let page = Page::first(MOST_VALUES);
        let mut status = object(json!({
            "_id": true, "name": true, "order": true, "createdAt": true, "color": true,
        }));
        for built_in in SECURITY_CASE_STATUS.built_ins {
            status.insert(built_in.flag.to_owned(), json!(true));
        }
        let (statuses, priorities) = futures::try_join!(
            read.records_as_oneuptime(
                "SecurityCaseStatus",
                json!({}),
                Value::Object(status),
                json!({}),
                page,
            ),
            read.records_as_oneuptime(
                "SecurityCasePriority",
                json!({}),
                json!({ "_id": true, "name": true }),
                json!({}),
                page,
            ),
        )?;
        let by_id = |rows: &[PgRow], column: &str| -> HashMap<String, String> {
            rows.iter()
                .filter_map(|row| Some((text(row, "_id")?, text(row, column)?)))
                .collect()
        };
        Ok(Self {
            colors: by_id(&statuses, "color"),
            statuses: statuses
                .iter()
                .map(|row| to_state_list_row(&SECURITY_CASE_STATUS, row))
                .collect(),
            priorities: by_id(&priorities, "name"),
        })
    }

    /// Whether a case in `status` is closed (`SecurityCaseStatuses.isClosed`): the status stands
    /// at the closing one or below it, or has no place in the list and carries its mark.
    fn closes(&self, status: &StateListRow) -> bool {
        reached_built_in(&SECURITY_CASE_STATUS, &self.statuses, status)
            .or_else(|| status.flags.first().copied())
            == Some(CLOSED)
    }

    /// The ids of the statuses a case is closed in, or of those it is open in.
    fn statuses_of(&self, closed: bool) -> Vec<String> {
        self.statuses
            .iter()
            .filter(|status| self.closes(status) == closed)
            .map(|status| status.id.clone())
            .collect()
    }

    /// The name of the status the column `key` of `record` holds.
    fn status(&self, record: &PgRow, key: &str) -> Option<&str> {
        let id = text(record, key)?;
        let status = self.statuses.iter().find(|status| status.id == id)?;
        Some(&status.name)
    }

    /// The name of the priority the column `key` of `record` holds.
    fn priority(&self, record: &PgRow, key: &str) -> Option<&str> {
        self.priorities.get(&text(record, key)?).map(String::as_str)
    }
}

/// A case as it is drawn (`getSecurityCaseCardWords`): where it stands in the project's own
/// words, with the status's colour, how much fired on it and whom it is about.
fn card(case: &PgRow, values: &CaseValues) -> ReadCard {
    let status = values
        .status(case, "securityCaseStatusId")
        .filter(|name| !name.is_empty());
    let priority = values.priority(case, "securityCasePriorityId");
    let fired = value_of(case, "detectionCount").as_i64().unwrap_or(0);
    let about = named_entities(case);
    // Without a status the colour would stand beside the priority.
    let color = status
        .and_then(|_| text(case, "securityCaseStatusId"))
        .and_then(|id| values.colors.get(&id).cloned());
    ReadCard {
        title: "Security case".to_owned(),
        heading: name_of(case),
        kind: "Security case",
        line: [status, priority]
            .into_iter()
            .flatten()
            .map(|name| json!(name).into())
            .collect(),
        facts: vec![
            (term("Detections").into(), figure(fired).into()),
            (
                term("Entities").into(),
                match about.is_empty() {
                    true => Shown::Data(json!("-")),
                    false => list(about).into(),
                },
            ),
        ],
        status_color: color,
    }
}

/// Whom a case is about, each by its kind's word: "IP Address: 198.51.100.7".
fn named_entities(case: &PgRow) -> Vec<Sentence> {
    let listed = plain(case, "entities").and_then(Value::as_array);
    listed
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .filter_map(|entity| {
            let value = text(entity, "value").filter(|value| !value.trim().is_empty())?;
            let kind = text(entity, "type");
            let kind = ENTITY_KINDS
                .into_iter()
                .find(|known| kind.as_deref() == Some(*known))
                .unwrap_or(OTHER_KIND);
            Some(Sentence::of(
                "{{type}}: {{value}}",
                vec![("type", term(kind)), ("value", said(value))],
            ))
        })
        .collect()
}

/// The cases of a list, under an answer. What a project calls a status and a priority is data.
fn cases_shown(rows: &[Row]) -> ReadWidget {
    let columns = [
        Column::text("case", "Case"),
        Column::text("title", "Title"),
        Column::text("status", "Status"),
        Column::text("priority", "Priority"),
        Column::text("aiVerdict", "AI Verdict"),
    ];
    let cells = cells_with(rows, &columns, |key, value| match key {
        "aiVerdict" => named(value, &AI_VERDICTS),
        _ => value.into(),
    });
    let title = Sentence::of(
        "Security cases ({{count}})",
        vec![("count", figure(rows.len()))],
    );
    ReadWidget::table(&title, &columns, cells)
}

/// Whom a record is about, each with what it is: `User: ana, IP Address: 198.51.100.7`.
fn entities(record: &PgRow) -> String {
    let listed = plain(record, "entities").and_then(Value::as_array);
    listed
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .filter_map(|entity| {
            let value = text(entity, "value")?;
            Some(match text(entity, "type") {
                Some(kind) => format!("{kind}: {value}"),
                None => value,
            })
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The texts of a list column, joined.
fn listed(record: &PgRow, key: &str) -> String {
    plain(record, key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

/// A case as it is called: its number and its title.
fn name_of(case: &PgRow) -> String {
    let number = text(case, "caseNumberWithPrefix").unwrap_or_else(|| "Case".to_owned());
    let title = text(case, "title").unwrap_or_default();
    format!("{number} {title}").trim().to_owned()
}

/// The incident a case declared, by its number and title; one its reader may not open is said to
/// be there and not named.
async fn declared_incident(read: Reader<'_>, case: &PgRow) -> Result<Option<String>, ToolError> {
    let Some(id) = text(case, "incidentId") else {
        return Ok(None);
    };
    let incident = part(
        read.records(
            "Incident",
            json!({ "_id": id }),
            json!({ "_id": true, "incidentNumberWithPrefix": true, "title": true }),
            json!({}),
            Page::first(1),
        )
        .await,
        "the incident",
        &mut Vec::new(),
    )?;
    Ok(Some(match incident.first() {
        Some(incident) => {
            let number =
                text(incident, "incidentNumberWithPrefix").unwrap_or_else(|| "Incident".to_owned());
            let title = text(incident, "title").unwrap_or_default();
            format!("{number} {title}").trim().to_owned()
        }
        None => "one that is not readable with your permissions".to_owned(),
    }))
}

/// One case: how it was closed or stands, what fired on it, the incident it declared and what
/// OneUptime AI made of it.
async fn one_case(read: Reader<'_>, id: &str, page: Page) -> Result<ToolOutput, ToolError> {
    if parse_node_uuid(id).is_none() {
        return Err(ToolError::bad_data(
            "securityCaseId must be a security case's ID: list cases with query_security_cases first.",
        ));
    }
    let case = read
        .records(
            "SecurityCase",
            json!({ "_id": id }),
            json!({
                "_id": true, "caseNumberWithPrefix": true, "title": true, "description": true,
                "securityCaseStatusId": true, "securityCasePriorityId": true, "verdict": true,
                "closingNote": true, "source": true, "entities": true, "mitreTactics": true,
                "mitreTechniques": true, "detectionCount": true, "firstDetectedAt": true,
                "lastDetectedAt": true, "createdAt": true, "closedAt": true, "incidentId": true,
                "aiVerdict": true, "aiSuggestedSecurityCasePriorityId": true,
            }),
            json!({}),
            Page::first(1),
        )
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| {
            ToolError::bad_data("Security case not found (or you do not have access to it).")
        })?;
    let of_case = json!({ "securityCaseId": id });
    let mut hidden = Vec::new();
    let values = CaseValues::of_the_project(read).await?;
    let incident = declared_incident(read, &case).await?;
    let detections = part(
        read.records(
            "SecurityDetection",
            of_case.clone(),
            json!({
                "_id": true, "title": true, "severity": true, "source": true, "ruleName": true,
                "entities": true, "eventCount": true, "fireCount": true, "firstSeenAt": true,
                "lastSeenAt": true, "sampleMessage": true,
            }),
            json!({ "lastSeenAt": "DESC" }),
            page,
        )
        .await,
        "what was detected",
        &mut hidden,
    )?;
    let total = match hidden.is_empty() {
        true => read.count("SecurityDetection", object(of_case)).await?,
        false => 0,
    };
    let told: Row = vec![
        ("securityCaseId", value_of(&case, "_id")),
        ("case", value_of(&case, "caseNumberWithPrefix")),
        ("title", value_of(&case, "title")),
        ("description", value_of(&case, "description")),
        (
            "status",
            json!(values.status(&case, "securityCaseStatusId")),
        ),
        (
            "priority",
            json!(values.priority(&case, "securityCasePriorityId")),
        ),
        ("verdict", value_of(&case, "verdict")),
        ("closingNote", value_of(&case, "closingNote")),
        ("source", value_of(&case, "source")),
        ("entities", json!(entities(&case))),
        ("mitreTactics", json!(listed(&case, "mitreTactics"))),
        ("mitreTechniques", json!(listed(&case, "mitreTechniques"))),
        ("detections", value_of(&case, "detectionCount")),
        ("firstDetectedAt", moment_text(&case, "firstDetectedAt")),
        ("lastDetectedAt", moment_text(&case, "lastDetectedAt")),
        ("openedAt", moment_text(&case, "createdAt")),
        ("closedAt", moment_text(&case, "closedAt")),
        ("declaredIncident", json!(incident)),
        ("aiVerdict", value_of(&case, "aiVerdict")),
        (
            "aiSuggestedPriority",
            json!(values.priority(&case, "aiSuggestedSecurityCasePriorityId")),
        ),
    ];
    let fired: Vec<Row> = detections
        .iter()
        .map(|detection| {
            vec![
                ("detection", value_of(detection, "title")),
                ("severity", value_of(detection, "severity")),
                ("source", value_of(detection, "source")),
                ("rule", value_of(detection, "ruleName")),
                ("entities", json!(entities(detection))),
                ("events", value_of(detection, "eventCount")),
                ("fired", value_of(detection, "fireCount")),
                ("firstSeenAt", moment_text(detection, "firstSeenAt")),
                ("lastSeenAt", moment_text(detection, "lastSeenAt")),
                ("sampleEventMessage", value_of(detection, "sampleMessage")),
            ]
        })
        .collect();
    let case_told = serialize_rows(&[told], KEEP_OBSERVABLES);
    let fired_told = serialize_rows(&fired, KEEP_OBSERVABLES);
    let fired_text = match hidden.is_empty() {
        true => format!(
            "Detections (latest first):\n{}",
            page.saying_which_rows(fired.len(), total, &fired_told.text)
        ),
        false => "Detections: not readable with your permissions.".to_owned(),
    };
    let called = said(name_of(&case));
    let label = match hidden.is_empty() {
        true => {
            let detections = counted(DETECTIONS, usize::try_from(total).unwrap_or(usize::MAX));
            Sentence::of(
                "Security case {{case}} ({{detections}})",
                vec![("case", called), ("detections", detections)],
            )
        }
        false => Sentence::of(
            "{{kind}} {{name}}",
            vec![("kind", term("Security case")), ("name", called)],
        ),
    };
    Ok(ToolOutput::of(
        Serialized {
            text: format!("Case:\n{}\n\n{fired_text}", case_told.text),
            row_count: 1 + fired.len(),
            redaction_count: case_told.redaction_count + fired_told.redaction_count,
            is_truncated: case_told.is_truncated || fired_told.is_truncated,
        },
        label,
        CitationTarget::page("SecurityCaseView").with("securityCaseId", id),
    )
    .showing(Some(card(&case, &values).into())))
}

/// The cases about `entity`: those that detections about it are gathered in, and those that name
/// it among whom they are about.
fn about(entity: &str) -> Value {
    json!({
        "_type": "FilterGroups",
        "match": "AnyOf",
        "groups": [
            // As a case keeps whom its detections are gathered by (`getEntityCaseGroupingKey`). A
            // very long one is kept as its hash: the other way finds those.
            { "groupingKey": format!("entity:{}", entity.to_lowercase()) },
            { "entities": contains(&format!("\"value\": {}", json!(entity))) },
        ],
    })
}

/// `query_security_cases`: the project's cases, the latest first, or one with what fired on it.
pub(super) async fn query_security_cases(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    if let Some(id) = args.string("securityCaseId") {
        // `limit` is of a list of cases; of one case the latest detections are told.
        let page = Page {
            limit: MAX_DETECTIONS,
            ..Page::asked(&args, MAX_DETECTIONS, MAX_DETECTIONS)
        };
        return one_case(read, id, page).await;
    }
    let which = Which::asked(&args)?;
    let page = Page::asked(&args, 10, 25);
    let values = CaseValues::of_the_project(read).await?;
    let mut query = Map::new();
    if which != Which::All {
        let statuses = values.statuses_of(which == Which::Closed);
        query.insert("securityCaseStatusId".to_owned(), any_of(&statuses));
    }
    let entity = args.string("entity");
    if let Some(entity) = entity {
        query.insert("filterGroups".to_owned(), about(entity));
    }
    let cases = read
        .records(
            "SecurityCase",
            Value::Object(query.clone()),
            json!({
                "_id": true, "caseNumberWithPrefix": true, "title": true,
                "securityCaseStatusId": true, "securityCasePriorityId": true, "verdict": true,
                "aiVerdict": true, "entities": true, "detectionCount": true, "createdAt": true,
                "closedAt": true,
            }),
            json!({ "createdAt": "DESC" }),
            page,
        )
        .await?;
    let total = read.count("SecurityCase", query).await?;
    let rows: Vec<Row> = cases
        .iter()
        .map(|case| {
            vec![
                ("securityCaseId", value_of(case, "_id")),
                ("case", value_of(case, "caseNumberWithPrefix")),
                ("title", value_of(case, "title")),
                ("status", json!(values.status(case, "securityCaseStatusId"))),
                (
                    "priority",
                    json!(values.priority(case, "securityCasePriorityId")),
                ),
                ("verdict", value_of(case, "verdict")),
                ("aiVerdict", value_of(case, "aiVerdict")),
                ("entities", json!(entities(case))),
                ("detections", value_of(case, "detectionCount")),
                ("openedAt", moment_text(case, "createdAt")),
                ("closedAt", moment_text(case, "closedAt")),
            ]
        })
        .collect();
    let mut result = serialize_rows(&rows, KEEP_OBSERVABLES);
    result.text = page.saying_which_rows(rows.len(), total, &result.text);
    Ok(ToolOutput::of(
        result,
        which.label(entity, total),
        CitationTarget::page("SecurityCases"),
    )
    .showing((!rows.is_empty()).then(|| cases_shown(&rows))))
}

/// `query_security_playbooks`: the playbooks that are on, by name, each with what starts it and
/// its steps in words.
pub(super) async fn query_security_playbooks(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    let page = Page::asked(&args, 50, 50);
    let query = json!({ "isEnabled": true });
    let playbooks = read
        .records(
            "SecurityPlaybook",
            query.clone(),
            json!({
                "_id": true, "name": true, "description": true, "trigger": true,
                "minimumSecurityCasePriorityId": true, "steps": true,
            }),
            json!({ "name": "ASC" }),
            page,
        )
        .await?;
    let total = read.count("SecurityPlaybook", object(query)).await?;
    let values = CaseValues::of_the_project(read).await?;
    let rows: Vec<Row> = playbooks
        .iter()
        .map(|playbook| {
            vec![
                ("securityPlaybookId", value_of(playbook, "_id")),
                ("name", value_of(playbook, "name")),
                ("description", value_of(playbook, "description")),
                ("startsOn", value_of(playbook, "trigger")),
                (
                    "minimumPriority",
                    json!(values.priority(playbook, "minimumSecurityCasePriorityId")),
                ),
                (
                    "steps",
                    json!(playbook_steps_in_words(playbook.get("steps"))),
                ),
            ]
        })
        .collect();
    let mut result = serialize_rows(&rows, KEEP_OBSERVABLES);
    result.text = page.saying_which_rows(rows.len(), total, &result.text);
    Ok(ToolOutput::of(
        result,
        Sentence::of(
            "Security playbooks that are on ({{count}})",
            vec![("count", figure(total))],
        ),
        CitationTarget::page("SecurityPlaybooks"),
    ))
}
