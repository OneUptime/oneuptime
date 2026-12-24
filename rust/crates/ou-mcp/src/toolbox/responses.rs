//! Incidents and alerts: which there are, what one is about, and what was done about it, when and
//! by whom (`Common/Server/Utils/AI/Toolbox/{IncidentTools,AlertTools,TimelineTools}.ts`). The
//! records are read with the caller's permissions, so a private incident or alert, one whose
//! labels the caller does not reach, and anything of either, is read by whoever may open it alone.

use chrono::{DateTime, Duration, Utc};
use ou_ai::prompt_text;
use ou_ai::read_widgets::{Column, ReadWidget, RecordList, Shown};
use ou_ai::setup_actions::words::{term, text as said, PluralTemplate, Sentence};
use ou_db_pg::{InteractionProps, PgRow};
use ou_sandbox::js::utf16::utf16_slice;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::args::Args;
use super::citation::CitationTarget;
use super::error::ToolError;
use super::meaning::{self, Score, Terms};
use super::read::{
    between, moment, moment_text, natural_names, number, object, part, person, pg_table, plain,
    related, related_names, round2, saying_what_is_hidden, text, Page, Reader,
};
use super::serialize::{serialize_last_rows, serialize_rows, Row, Serialized, HIDE_ALL};
use super::shown::{counted, field, figure, item};
use super::ToolOutput;

/// The most entries of a timeline: the newest ones.
const MAX_TIMELINE_ENTRIES: i64 = 50;

/// The most records a search ranks, and the most it looks for them among: the newest the database
/// finds in the project, of which the caller may not reach all.
const MAX_SEARCH_CANDIDATES: u32 = 100;
const MAX_SEARCH_FOUND: i64 = 1_000;

/// The most of a record's title, and of each other text, a search ranks it by; and the most of a
/// text a result shows.
const MAX_RANKED_TITLE: usize = 300;
const MAX_RANKED_TEXT: usize = 900;
const MAX_SHOWN_TEXT: usize = 1_000;

/// What tells an incident's records from an alert's.
pub(super) struct Kind {
    /// As in "Incident #42".
    noun: &'static str,
    /// The argument that names one, and the column its records name it by.
    id_key: &'static str,
    table: &'static str,
    number_key: &'static str,
    state_key: &'static str,
    state_id_key: &'static str,
    severity_key: &'static str,
    states: &'static str,
    owner_teams: &'static str,
    owner_users: &'static str,
    /// How many owners of each kind are named.
    max_owners: u32,
    timeline: &'static str,
    timeline_state: &'static str,
    internal_notes: &'static str,
    public_notes: Option<&'static str>,
    feed: &'static str,
    feed_event_key: &'static str,
    /// The feed's events its other entries already tell.
    told_already: &'static [&'static str],
    list_page: &'static str,
    view_page: &'static str,
    /// The texts a search looks in beside the title, the most telling first, and the ones a
    /// result shows.
    searched: &'static [&'static str],
    shown: &'static [&'static str],
    /// What the Dashboard draws a list of them as, and what its sentences call one.
    list: RecordList,
    named_as: &'static str,
    words: Words,
}

/// What is said of a kind's records, as the Dashboard words it.
struct Words {
    one: &'static str,
    unnumbered: &'static str,
    found: &'static str,
    matching: &'static str,
    no_query: &'static str,
    timeline: &'static str,
    timeline_read: &'static str,
    timeline_of_none: &'static str,
    timeline_not_found: &'static str,
}

pub(super) static INCIDENT: Kind = Kind {
    noun: "Incident",
    id_key: "incidentId",
    table: "Incident",
    number_key: "incidentNumber",
    state_key: "currentIncidentState",
    state_id_key: "currentIncidentStateId",
    severity_key: "incidentSeverity",
    states: "IncidentState",
    owner_teams: "IncidentOwnerTeam",
    owner_users: "IncidentOwnerUser",
    max_owners: 25,
    timeline: "IncidentStateTimeline",
    timeline_state: "incidentState",
    internal_notes: "IncidentInternalNote",
    public_notes: Some("IncidentPublicNote"),
    feed: "IncidentFeed",
    feed_event_key: "incidentFeedEventType",
    told_already: &["IncidentStateChanged", "PublicNote", "PrivateNote"],
    list_page: "Incidents",
    view_page: "IncidentView",
    searched: &[
        "rootCause",
        "remediationNotes",
        "description",
        "postmortemNote",
    ],
    shown: &["rootCause", "remediationNotes", "postmortemNote"],
    list: RecordList::Incidents,
    named_as: "incident",
    words: Words {
        one: "Incident {{incident}}",
        unnumbered: "Incident",
        found: "Incident search \"{{query}}\" ({{count}} found)",
        matching: "Incidents matching \"{{query}}\" ({{count}})",
        no_query: "Incident search (no query)",
        timeline: "Incident {{incident}} timeline",
        timeline_read: "Incident {{incident}} timeline ({{entries}})",
        timeline_of_none: "Incident timeline (no incident id)",
        timeline_not_found: "Incident timeline (not found)",
    },
};

pub(super) static ALERT: Kind = Kind {
    noun: "Alert",
    id_key: "alertId",
    table: "Alert",
    number_key: "alertNumber",
    state_key: "currentAlertState",
    state_id_key: "currentAlertStateId",
    severity_key: "alertSeverity",
    states: "AlertState",
    owner_teams: "AlertOwnerTeam",
    owner_users: "AlertOwnerUser",
    max_owners: 10,
    timeline: "AlertStateTimeline",
    timeline_state: "alertState",
    internal_notes: "AlertInternalNote",
    public_notes: None,
    feed: "AlertFeed",
    feed_event_key: "alertFeedEventType",
    told_already: &["AlertStateChanged", "PrivateNote"],
    list_page: "Alerts",
    view_page: "AlertView",
    searched: &["rootCause", "remediationNotes", "description"],
    shown: &["rootCause", "remediationNotes"],
    list: RecordList::Alerts,
    named_as: "alert",
    words: Words {
        one: "Alert {{alert}}",
        unnumbered: "Alert",
        found: "Alert search \"{{query}}\" ({{count}} found)",
        matching: "Alerts matching \"{{query}}\" ({{count}})",
        no_query: "Alert search (no query)",
        timeline: "Alert {{alert}} timeline",
        timeline_read: "Alert {{alert}} timeline ({{entries}})",
        timeline_of_none: "Alert timeline (no alert id)",
        timeline_not_found: "Alert timeline (not found)",
    },
};

impl Kind {
    /// The page of one record.
    fn page_of(&self, id: &str) -> CitationTarget {
        CitationTarget::page(self.view_page).with(self.id_key, id)
    }

    /// The number a person names one by, when it has one.
    fn number_of(&self, record: Option<&PgRow>) -> Option<String> {
        record
            .and_then(|record| text(record, self.number_key))
            .filter(|number| number != "0")
            .map(|number| format!("#{number}"))
    }

    /// How a person names one: by its number, or its id when it has none.
    fn name_of(&self, record: Option<&PgRow>, id: &str) -> String {
        self.number_of(record).unwrap_or_else(|| id.to_owned())
    }

    /// The list of `rows` under an answer, each as the Dashboard draws one.
    fn listed(&self, title: &Sentence, rows: &[Row]) -> Option<ReadWidget> {
        let drawn = [
            "id",
            self.number_key,
            "title",
            "description",
            "state",
            "severity",
            "createdAt",
        ];
        let items = rows.iter().map(|row| item(row, &drawn)).collect();
        (!rows.is_empty()).then(|| ReadWidget::records(self.list, title, items))
    }

    /// The answer about one record: its label by its number or its id, and the record as the
    /// Dashboard draws one.
    fn answer_about(
        &self,
        id: &str,
        record: Option<&PgRow>,
        rows: &[Row],
        result: Serialized,
    ) -> ToolOutput {
        let named = |name: String| Sentence::of(self.words.one, vec![(self.named_as, said(name))]);
        let title = match self.number_of(record) {
            Some(number) => named(number),
            None => Sentence::plain(self.words.unnumbered),
        };
        ToolOutput::of(result, named(self.name_of(record, id)), self.page_of(id))
            .showing(self.listed(&title, rows))
    }
}

/// The ids of the project's states that are resolved, or not (`getResolvedIncidentStateIds`,
/// `getUnresolvedIncidentStateIds`), read as OneUptime since a project names its own states: the
/// state flagged resolved, and any placed at or after the first one flagged.
async fn state_ids(
    read: Reader<'_>,
    kind: &Kind,
    resolved: bool,
) -> Result<Vec<String>, ToolError> {
    let states = read
        .service
        .find_by(
            pg_table(kind.states)?,
            object(json!({ "projectId": read.project_id() })),
            Some(&object(
                json!({ "_id": true, "order": true, "isResolvedState": true }),
            )),
            Some(&object(json!({ "order": "ASC" }))),
            0,
            1_000,
            &InteractionProps::root(),
            false,
        )
        .await?
        .rows;
    let is_flagged =
        |state: &PgRow| plain(state, "isResolvedState").and_then(Value::as_bool) == Some(true);
    let first = states
        .iter()
        .filter(|state| is_flagged(state))
        .filter_map(|state| number(state, "order"))
        .reduce(f64::min);
    Ok(states
        .iter()
        .filter(|state| {
            let is_resolved = is_flagged(state)
                || matches!((number(state, "order"), first), (Some(order), Some(first)) if order >= first);
            is_resolved == resolved
        })
        .filter_map(|state| text(state, "_id"))
        .collect())
}

/// The record `id` of `kind` with the columns of `select`, when the caller may read it.
async fn one(
    read: Reader<'_>,
    kind: &Kind,
    id: &str,
    select: Value,
) -> Result<Option<PgRow>, ToolError> {
    let id = Uuid::parse_str(id).map_err(|_| {
        ToolError::bad_data(format!(
            "{} \"{id}\" is not a valid ID: it is a UUID like \"550e8400-e29b-41d4-a716-446655440000\".",
            kind.id_key
        ))
    })?;
    Ok(read
        .service
        .find_one_by_id(
            pg_table(kind.table)?,
            id,
            Some(&object(select)),
            &read.caller.props,
        )
        .await?)
}

/// A row's fields that an incident and an alert both have, in the order they are written.
fn common_fields(kind: &Kind, record: &PgRow) -> Row {
    let value = |key: &str| plain(record, key).cloned().unwrap_or(Value::Null);
    vec![
        ("id", value("_id")),
        (kind.number_key, value(kind.number_key)),
        ("title", value("title")),
        ("state", json!(related(record, kind.state_key, "name"))),
        (
            "severity",
            json!(related(record, kind.severity_key, "name")),
        ),
    ]
}

/// `query_incidents` with an `incidentId`: everything an agent needs of one incident.
async fn one_incident(read: Reader<'_>, id: &str) -> Result<ToolOutput, ToolError> {
    let kind = &INCIDENT;
    let incident = one(
        read,
        kind,
        id,
        json!({
            "_id": true,
            "title": true,
            "description": true,
            "incidentNumber": true,
            "createdAt": true,
            "currentIncidentState": { "name": true },
            "incidentSeverity": { "name": true },
            "monitors": { "_id": true, "name": true },
            "serviceLevelObjectives": { "name": true },
            "labels": { "name": true },
            "rootCause": true,
            "remediationNotes": true,
            "postmortemNote": true,
        }),
    )
    .await?;
    let mut rows: Vec<Row> = Vec::new();
    let mut hidden = Vec::new();
    if let Some(incident) = &incident {
        let (teams, users) = read
            .owners(
                [kind.owner_teams, kind.owner_users],
                kind.id_key,
                id,
                kind.max_owners,
                &mut hidden,
            )
            .await?;
        let value = |key: &str| plain(incident, key).cloned().unwrap_or(Value::Null);
        let created_at = moment_text(incident, "createdAt");
        let mut row = common_fields(kind, incident);
        row.insert(3, ("description", value("description")));
        row.extend([
            ("createdAt", created_at.clone()),
            ("ownerTeams", json!(teams)),
            ("ownerUsers", json!(users)),
            (
                "affectedMonitors",
                json!(related_names(incident, "monitors")),
            ),
            // A burn-rate incident has no monitors: its SLO is what it is about.
            (
                "affectedSlos",
                json!(related_names(incident, "serviceLevelObjectives")),
            ),
            ("labels", json!(natural_names(incident, "labels"))),
            ("rootCause", value("rootCause")),
            ("remediationNotes", value("remediationNotes")),
            ("postmortemNote", value("postmortemNote")),
            // Where to start reading the affected services' telemetry.
            ("telemetryWindowStart", created_at),
        ]);
        rows.push(row);
    }
    let mut result = serialize_rows(&rows, HIDE_ALL);
    result.text = saying_what_is_hidden(&hidden, result.text);
    Ok(kind.answer_about(id, incident.as_ref(), &rows, result))
}

/// `query_alerts` with an `alertId`: one alert, with what it is about, whose it is, and why it
/// happened.
async fn one_alert(read: Reader<'_>, id: &str) -> Result<ToolOutput, ToolError> {
    let kind = &ALERT;
    let alert = one(
        read,
        kind,
        id,
        json!({
            "_id": true,
            "title": true,
            "description": true,
            "alertNumber": true,
            "createdAt": true,
            "currentAlertState": { "name": true },
            "alertSeverity": { "name": true },
            "monitor": { "name": true },
            "serviceLevelObjectives": { "name": true },
            "labels": { "name": true },
            "rootCause": true,
            "remediationNotes": true,
        }),
    )
    .await?;
    let mut rows: Vec<Row> = Vec::new();
    let mut hidden = Vec::new();
    if let Some(alert) = &alert {
        let (teams, users) = read
            .owners(
                [kind.owner_teams, kind.owner_users],
                kind.id_key,
                id,
                kind.max_owners,
                &mut hidden,
            )
            .await?;
        let value = |key: &str| plain(alert, key).cloned().unwrap_or(Value::Null);
        let mut row = common_fields(kind, alert);
        row.insert(3, ("description", value("description")));
        row.extend([
            ("monitor", json!(related(alert, "monitor", "name"))),
            (
                "slos",
                json!(related_names(alert, "serviceLevelObjectives")),
            ),
            ("createdAt", moment_text(alert, "createdAt")),
            ("ownerTeams", json!(teams)),
            ("ownerUsers", json!(users)),
            ("labels", json!(natural_names(alert, "labels"))),
            ("rootCause", value("rootCause")),
            ("remediationNotes", value("remediationNotes")),
        ]);
        rows.push(row);
    }
    let mut result = serialize_rows(&rows, HIDE_ALL);
    result.text = saying_what_is_hidden(&hidden, result.text);
    Ok(kind.answer_about(id, alert.as_ref(), &rows, result))
}

/// Which records a list holds, by their state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StateFilter {
    Active,
    Resolved,
    Any,
}

impl StateFilter {
    /// The one `state` names, in any case; every state without it. A word that is none of them is
    /// refused with the ones there are: taken for a list of nothing, it would tell that nothing is
    /// open.
    fn asked(args: &Args<'_>) -> Result<Self, ToolError> {
        let Some(word) = args.string("state") else {
            return Ok(Self::Any);
        };
        match word.to_lowercase().as_str() {
            "active" => Ok(Self::Active),
            "resolved" => Ok(Self::Resolved),
            "any" => Ok(Self::Any),
            _ => Err(ToolError::bad_data(format!(
                "Invalid state: {word}. Use one of: active, resolved, any."
            ))),
        }
    }
}

/// A page of the newest records of `kind`, and how many there are in all.
struct Listed {
    records: Vec<PgRow>,
    total: u64,
    page: Page,
    /// How many hours back the list reaches; none when it has no window.
    hours: Option<i64>,
}

impl Listed {
    /// Since when the records were created, as the line under their list; `whenever` for a list
    /// with no window.
    fn created(&self, whenever: &'static str) -> Sentence {
        match self.hours {
            Some(hours) => Sentence::of(
                "Created in the last {{hours}}h",
                vec![("hours", figure(hours))],
            ),
            None => Sentence::plain(whenever),
        }
    }
}

/// The records of `kind` in the states `filter` takes, newest first. What is open now is listed
/// whenever it was opened, unless the caller named a window.
async fn list(
    read: Reader<'_>,
    args: &Args<'_>,
    kind: &Kind,
    filter: StateFilter,
    default_hours: i64,
    select: Value,
) -> Result<Listed, ToolError> {
    let hours = args.number("createdWithinHours", default_hours, 1, 720);
    let hours =
        (filter != StateFilter::Active || args.has_number("createdWithinHours")).then_some(hours);
    let page = Page {
        skip: u32::try_from(args.number("skip", 0, 0, 500)).unwrap_or(0),
        limit: u32::try_from(args.number("limit", 10, 1, 25)).unwrap_or(10),
    };
    let mut query = Map::new();
    if let Some(hours) = hours {
        query.insert(
            "createdAt".to_owned(),
            between(args.now() - Duration::hours(hours), args.now()),
        );
    }
    if filter != StateFilter::Any {
        let states = state_ids(read, kind, filter == StateFilter::Resolved).await?;
        query.insert(
            kind.state_id_key.to_owned(),
            json!({ "_type": "Includes", "value": states }),
        );
    }
    let total = read.count(kind.table, query.clone()).await?;
    let records = read
        .records(
            kind.table,
            Value::Object(query),
            select,
            json!({ "createdAt": "DESC" }),
            page,
        )
        .await?;
    Ok(Listed {
        records,
        total,
        page,
        hours,
    })
}

/// `query_incidents`: the newest incidents by state, or one of them in full.
pub(super) async fn query_incidents(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    if let Some(id) = args.string("incidentId") {
        return one_incident(read, id).await;
    }
    let filter = StateFilter::asked(&args)?;
    let kind = &INCIDENT;
    let listed = list(
        read,
        &args,
        kind,
        filter,
        168,
        json!({
            "_id": true,
            "title": true,
            "incidentNumber": true,
            "createdAt": true,
            "currentIncidentState": { "name": true },
            "incidentSeverity": { "name": true },
        }),
    )
    .await?;
    let rows: Vec<Row> = listed
        .records
        .iter()
        .map(|incident| {
            let mut row = common_fields(kind, incident);
            row.push(("createdAt", moment_text(incident, "createdAt")));
            row
        })
        .collect();
    let mut result = serialize_rows(&rows, HIDE_ALL);
    result.text = listed
        .page
        .saying_which_rows(rows.len(), listed.total, &result.text);
    let (title, label) = match (filter, listed.hours) {
        (StateFilter::Active, None) => (
            "Active incidents ({{count}})",
            "Active incidents ({{count}} total)",
        ),
        (StateFilter::Active, Some(_)) => (
            "Active incidents ({{count}})",
            "Active incidents, last {{hours}}h ({{count}} total)",
        ),
        (StateFilter::Resolved, None) => (
            "Resolved incidents ({{count}})",
            "Resolved incidents ({{count}} total)",
        ),
        (StateFilter::Resolved, Some(_)) => (
            "Resolved incidents ({{count}})",
            "Resolved incidents, last {{hours}}h ({{count}} total)",
        ),
        (StateFilter::Any, None) => ("Incidents ({{count}})", "Incidents ({{count}} total)"),
        (StateFilter::Any, Some(_)) => (
            "Incidents ({{count}})",
            "Incidents, last {{hours}}h ({{count}} total)",
        ),
    };
    let count = ("count", figure(listed.total));
    let title = Sentence::of(title, vec![count.clone()]);
    let mut values = vec![count];
    values.extend(listed.hours.map(|hours| ("hours", figure(hours))));
    let list = kind
        .listed(&title, &rows)
        .map(|list| list.saying(&listed.created("Regardless of when they were created")));
    Ok(ToolOutput::of(
        result,
        Sentence::of(label, values),
        CitationTarget::page(kind.list_page),
    )
    .showing(list))
}

/// `query_alerts`: the newest alerts by state, each with the monitor or SLO it is about, or one
/// of them in full.
pub(super) async fn query_alerts(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    if let Some(id) = args.string("alertId") {
        return one_alert(read, id).await;
    }
    let filter = StateFilter::asked(&args)?;
    let kind = &ALERT;
    let listed = list(
        read,
        &args,
        kind,
        filter,
        24,
        json!({
            "_id": true,
            "title": true,
            "alertNumber": true,
            "createdAt": true,
            "currentAlertState": { "name": true },
            "alertSeverity": { "name": true },
            "monitor": { "name": true },
            "serviceLevelObjectives": { "name": true },
        }),
    )
    .await?;
    let rows: Vec<Row> = listed
        .records
        .iter()
        .map(|alert| {
            let mut row = common_fields(kind, alert);
            row.extend([
                ("monitor", json!(related(alert, "monitor", "name"))),
                (
                    "slos",
                    json!(related_names(alert, "serviceLevelObjectives")),
                ),
                ("createdAt", moment_text(alert, "createdAt")),
            ]);
            row
        })
        .collect();
    let mut result = serialize_rows(&rows, HIDE_ALL);
    result.text = listed
        .page
        .saying_which_rows(rows.len(), listed.total, &result.text);
    let is_paged = listed.total > rows.len() as u64;
    let label = match (filter, listed.hours.is_some(), is_paged) {
        (StateFilter::Active, false, false) => "Active alerts ({{count}} found)",
        (StateFilter::Active, false, true) => "Active alerts ({{count}} of {{total}})",
        (StateFilter::Active, true, false) => "Active alerts, last {{hours}}h ({{count}} found)",
        (StateFilter::Active, true, true) => {
            "Active alerts, last {{hours}}h ({{count}} of {{total}})"
        }
        (StateFilter::Resolved, _, false) => "Resolved alerts, last {{hours}}h ({{count}} found)",
        (StateFilter::Resolved, _, true) => {
            "Resolved alerts, last {{hours}}h ({{count}} of {{total}})"
        }
        (StateFilter::Any, _, false) => "Alerts, last {{hours}}h ({{count}} found)",
        (StateFilter::Any, _, true) => "Alerts, last {{hours}}h ({{count}} of {{total}})",
    };
    let count = ("count", figure(rows.len()));
    let title = Sentence::of("Alerts ({{count}})", vec![count.clone()]);
    let mut values = vec![count];
    values.extend(listed.hours.map(|hours| ("hours", figure(hours))));
    values.extend(is_paged.then(|| ("total", figure(listed.total))));
    let list = kind
        .listed(&title, &rows)
        .map(|list| list.saying(&listed.created("Currently unresolved alerts")));
    Ok(ToolOutput::of(
        result,
        Sentence::of(label, values),
        CitationTarget::page(kind.list_page),
    )
    .showing(list))
}

/// The ids of the project's records of `kind` whose texts say what `text` says, or hold it as
/// typed (`MeaningSearch.getCondition`), the newest first. Only ids, read as OneUptime: which of
/// them are the caller's to read is weighed when the records are read.
async fn found_ids(
    read: Reader<'_>,
    kind: &Kind,
    text: &str,
    terms: &Terms,
    since: DateTime<Utc>,
) -> Result<Vec<String>, ToolError> {
    let pool = read.service.primary_pool().ok_or_else(|| {
        ToolError::bad_data("This server has no database to search. Nothing was searched.")
    })?;
    let project = Uuid::parse_str(read.project_id())
        .map_err(|_| ToolError::bad_data("The project's ID is not valid."))?;
    let conditions: Vec<String> = std::iter::once("title")
        .chain(kind.searched.iter().copied())
        .map(|column| {
            format!("\"{column}\" ILIKE $3 OR ($4::text IS NOT NULL AND \"{column}\" ~* $4)")
        })
        .collect();
    let ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT \"_id\" FROM \"{}\" WHERE \"projectId\" = $1 AND \"deletedAt\" IS NULL AND \"createdAt\" >= $2 AND ({}) ORDER BY \"createdAt\" DESC LIMIT $5",
        kind.table,
        conditions.join(" OR ")
    )))
    .bind(project)
    .bind(since)
    .bind(format!(
        "%{}%",
        ou_db_pg::query::escape_like_literal(&text.to_lowercase())
    ))
    .bind(terms.database_pattern())
    .bind(MAX_SEARCH_FOUND)
    .fetch_all(pool)
    .await
    .map_err(|error| {
        tracing::error!(error = %error, "a search of past records failed");
        ToolError::bad_data("The search failed. Try again, or with other words.")
    })?;
    Ok(ids.iter().map(Uuid::to_string).collect())
}

/// `search_incidents` and `search_alerts`: past records that say what happened, in any words, the
/// closest first, each with what it matched on.
pub(super) async fn search(
    read: Reader<'_>,
    args: Args<'_>,
    kind: &'static Kind,
) -> Result<ToolOutput, ToolError> {
    let noun = kind.noun.to_lowercase();
    let Some(question) = args.string("searchText") else {
        return Ok(ToolOutput {
            result: Serialized {
                text: format!(
                    "Error: searchText is required. Provide the text to search past {noun}s for."
                ),
                row_count: 0,
                redaction_count: 0,
                is_truncated: false,
            },
            label: Sentence::plain(kind.words.no_query).into(),
            target: None,
            widget: None,
        });
    };
    let hours = args.number("createdWithinHours", 2160, 1, 8760);
    let limit = usize::try_from(args.number("limit", 5, 1, 15)).unwrap_or(5);
    let since = args.now() - Duration::hours(hours);
    let terms = Terms::read(question);

    let ids = found_ids(read, kind, question, &terms, since).await?;
    let mut select = object(json!({
        "_id": true,
        "title": true,
        kind.number_key: true,
        "createdAt": true,
        kind.state_key: { "name": true },
        kind.severity_key: { "name": true },
    }));
    for column in kind.searched {
        select.insert((*column).to_owned(), json!(true));
    }
    if kind.table == "Alert" {
        select.insert("monitor".to_owned(), json!({ "name": true }));
    }
    let candidates = match ids.is_empty() {
        true => Vec::new(),
        false => {
            read.records(
                kind.table,
                json!({ "_id": { "_type": "Includes", "value": ids } }),
                Value::Object(select),
                json!({ "createdAt": "DESC" }),
                Page::first(MAX_SEARCH_CANDIDATES),
            )
            .await?
        }
    };

    // Ranked by what each says: its title and the first of each of its texts.
    let cut = |record: &PgRow, key: &str, length: usize| {
        let said = text(record, key).unwrap_or_default();
        utf16_slice(&prompt_text::omit_embedded_data(&said).text, 0, length)
    };
    let documents: Vec<Terms> = candidates
        .iter()
        .map(|record| {
            let texts: Vec<String> = std::iter::once(cut(record, "title", MAX_RANKED_TITLE))
                .chain(
                    kind.searched
                        .iter()
                        .map(|key| cut(record, key, MAX_RANKED_TEXT)),
                )
                .filter(|said| !said.is_empty())
                .collect();
            Terms::read(&texts.join("\n"))
        })
        .collect();
    let scores = match terms.is_empty() {
        true => vec![Score::default(); candidates.len()],
        false => meaning::rank(&terms, &documents),
    };
    let typed = question.to_lowercase();
    let holds_typed = |record: &PgRow| {
        std::iter::once("title")
            .chain(kind.searched.iter().copied())
            .filter_map(|key| text(record, key))
            .collect::<Vec<_>>()
            .join("\n")
            .to_lowercase()
            .contains(&typed)
    };
    let mut matches: Vec<(&PgRow, Score)> = candidates
        .iter()
        .zip(scores)
        .filter(|(record, score)| score.is_match() || score.says_it_all() || holds_typed(record))
        .collect();
    matches.sort_by(|a, b| b.1.similarity.total_cmp(&a.1.similarity));
    matches.truncate(limit);

    let rows: Vec<Row> = matches
        .into_iter()
        .map(|(record, score)| {
            let mut row = common_fields(kind, record);
            if kind.table == "Alert" {
                row.push(("monitor", json!(related(record, "monitor", "name"))));
            }
            row.extend([
                ("createdAt", moment_text(record, "createdAt")),
                (
                    "matchedOn",
                    match score.shared_terms.is_empty() {
                        false => json!(score.shared_terms.join(", ")),
                        true => json!(format!(
                            "the text \"{}\"",
                            prompt_text::field(Some(question), 120, None)
                        )),
                    },
                ),
                ("similarity", json!(round2(score.similarity))),
            ]);
            for key in kind.shown {
                let shown = prompt_text::field(text(record, key).as_deref(), MAX_SHOWN_TEXT, None);
                row.push((key, json!(shown.trim())));
            }
            row
        })
        .collect();
    let mut result = serialize_rows(&rows, HIDE_ALL);
    if rows.is_empty() {
        result.text = format!("No past {noun} created in the last {hours} hours matches \"{question}\", by meaning or as typed. Try other words for what happened, or a longer createdWithinHours.");
    }
    let values = vec![("query", said(question)), ("count", figure(rows.len()))];
    let title = Sentence::of(kind.words.matching, values.clone());
    Ok(ToolOutput::of(
        result,
        Sentence::of(kind.words.found, values),
        CitationTarget::page(kind.list_page),
    )
    .showing(kind.listed(&title, &rows)))
}

/// An entry of a timeline.
struct Entry {
    at: Option<DateTime<Utc>>,
    row: Row,
    /// What a change of state says, in the Dashboard's words.
    change: Option<Sentence>,
}

impl Entry {
    /// What happened at the first of the moments `at` a record has.
    fn new(record: &PgRow, at: &[&str], kind: &str, author: &str, entry: Value) -> Self {
        let at = at
            .iter()
            .find_map(|key| plain(record, key).and_then(moment));
        Self {
            at,
            row: vec![
                ("at", json!(at.map(super::args::iso))),
                ("type", json!(kind)),
                ("author", json!(person(record, author))),
                ("entry", entry),
            ],
            change: None,
        }
    }

    /// A change of state of `record`, to the state its project named `state`.
    fn of_change(record: &PgRow, state: &str) -> Self {
        let state = ("state", said(state));
        let change = match text(record, "rootCause") {
            Some(cause) => Sentence::of(
                "State changed to {{state}}. Root cause: {{rootCause}}",
                vec![state, ("rootCause", said(cause))],
            ),
            None => Sentence::of("State changed to {{state}}", vec![state]),
        };
        let at = &["startsAt", "createdAt"];
        let entry = json!(change.english());
        Self {
            change: Some(change),
            ..Self::new(record, at, "state-change", "createdByUser", entry)
        }
    }

    /// Its row of the timeline's table: when, what kind of entry, by whom, and what it says.
    fn cells(&self) -> Vec<Shown> {
        let kind = field(&self.row, "type");
        let kind = match kind.as_str() {
            Some("state-change") => term("State change").into(),
            Some("internal-note") => term("Internal note").into(),
            Some("public-note") => term("Public note").into(),
            Some("feed") => term("Feed").into(),
            _ => Shown::Data(kind),
        };
        let entry = match &self.change {
            Some(change) => change.clone().into(),
            None => field(&self.row, "entry").into(),
        };
        vec![
            field(&self.row, "at").into(),
            kind,
            field(&self.row, "author").into(),
            entry,
        ]
    }
}

/// A place the entries of a timeline are read from.
struct Source {
    /// What it holds, in the words its reader is told when they may not read it.
    holds: &'static str,
    table: &'static str,
    query: Value,
    select: Value,
    entry: fn(&Kind, &PgRow) -> Entry,
}

impl Kind {
    /// Where the timeline of the record `id` of `project` is read from.
    fn sources(&self, id: &str, project: &str) -> Vec<Source> {
        let author = json!({ "name": true, "email": true });
        let of_this = |more: Value| {
            let mut query = object(json!({ self.id_key: id, "projectId": project }));
            query.extend(object(more));
            Value::Object(query)
        };
        let mut sources = vec![
            Source {
                holds: "state changes",
                table: self.timeline,
                query: of_this(json!({})),
                select: json!({
                    "_id": true,
                    "createdAt": true,
                    "startsAt": true,
                    "rootCause": true,
                    self.timeline_state: { "name": true },
                    "createdByUser": author,
                }),
                entry: |kind, change| {
                    let state = related(change, kind.timeline_state, "name");
                    Entry::of_change(change, state.as_deref().unwrap_or("(unknown)"))
                },
            },
            Source {
                holds: "internal notes",
                table: self.internal_notes,
                query: of_this(json!({})),
                select: json!({
                    "_id": true, "note": true, "createdAt": true, "createdByUser": author,
                }),
                entry: |_, record| {
                    let note = plain(record, "note").cloned().unwrap_or(Value::Null);
                    Entry::new(
                        record,
                        &["createdAt"],
                        "internal-note",
                        "createdByUser",
                        note,
                    )
                },
            },
        ];
        if let Some(table) = self.public_notes {
            sources.push(Source {
                holds: "public notes",
                table,
                // Published ones: one waiting for approval was told to nobody.
                query: of_this(json!({ "isPublished": true })),
                select: json!({
                    "_id": true, "note": true, "createdAt": true, "postedAt": true,
                    "createdByUser": author,
                }),
                entry: |_, record| {
                    let note = plain(record, "note").cloned().unwrap_or(Value::Null);
                    let at = &["postedAt", "createdAt"];
                    Entry::new(record, at, "public-note", "createdByUser", note)
                },
            });
        }
        sources.push(Source {
            holds: "activity feed",
            table: self.feed,
            query: of_this(json!({
                self.feed_event_key: { "_type": "IncludesNone", "value": self.told_already },
            })),
            select: json!({
                "_id": true,
                "feedInfoInMarkdown": true,
                self.feed_event_key: true,
                "createdAt": true,
                "postedAt": true,
                "user": author,
            }),
            entry: |kind, event| {
                let value = |key: &str| plain(event, key).cloned().unwrap_or(Value::Null);
                let at = &["postedAt", "createdAt"];
                let mut entry = Entry::new(event, at, "feed", "user", value("feedInfoInMarkdown"));
                entry.row.push(("eventType", value(kind.feed_event_key)));
                entry
            },
        });
        sources
    }
}

/// The newest records of `source`, and how many it holds in all.
async fn newest_of(
    read: Reader<'_>,
    source: &Source,
    page: Page,
) -> Result<(Vec<PgRow>, u64), ToolError> {
    futures::try_join!(
        read.records(
            source.table,
            source.query.clone(),
            source.select.clone(),
            json!({ "createdAt": "DESC" }),
            page,
        ),
        read.count(source.table, object(source.query.clone())),
    )
}

/// `get_incident_timeline` and `get_alert_timeline`: the state changes, notes and feed of one
/// record in one list, the newest of them, oldest first. What is left out of it is said: the
/// older entries, and what its reader may not read.
pub(super) async fn timeline(
    read: Reader<'_>,
    args: Args<'_>,
    kind: &'static Kind,
) -> Result<ToolOutput, ToolError> {
    let nothing = |said: String, label: &'static str| ToolOutput {
        result: Serialized {
            text: said,
            row_count: 0,
            redaction_count: 0,
            is_truncated: false,
        },
        label: Sentence::plain(label).into(),
        target: None,
        widget: None,
    };
    let noun = kind.noun.to_lowercase();
    let Some(id) = args.string(kind.id_key) else {
        let found_by = match kind.public_notes {
            Some(_) => "query_incidents or search_incidents",
            None => "query_alerts",
        };
        return Ok(nothing(
            format!(
                "Error: {} is required. Pass the {noun}'s ID (from {found_by}).",
                kind.id_key
            ),
            kind.words.timeline_of_none,
        ));
    };
    let limit = args.number("limit", MAX_TIMELINE_ENTRIES, 1, MAX_TIMELINE_ENTRIES);
    let Some(record) = one(
        read,
        kind,
        id,
        json!({ "_id": true, kind.number_key: true, "title": true }),
    )
    .await?
    else {
        return Ok(nothing(
            format!("{} {id} was not found in this project.", kind.noun),
            kind.words.timeline_not_found,
        ));
    };

    // Each source is read for its newest entries, as many as the timeline may have: the newest
    // of all of them are among these.
    let page = Page::first(u32::try_from(limit).unwrap_or(50));
    let sources = kind.sources(id, read.project_id());
    let found =
        futures::future::join_all(sources.iter().map(|source| newest_of(read, source, page))).await;
    let mut hidden = Vec::new();
    let mut total = 0;
    let mut entries: Vec<Entry> = Vec::new();
    for (source, found) in sources.iter().zip(found) {
        let (records, count) = part(found, source.holds, &mut hidden)?;
        total += count;
        entries.extend(records.iter().map(|record| (source.entry)(kind, record)));
    }
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.at));
    entries.truncate(usize::try_from(limit).unwrap_or(50));
    entries.reverse();
    let cells: Vec<Vec<Shown>> = entries.iter().map(Entry::cells).collect();
    let rows: Vec<Row> = entries.into_iter().map(|entry| entry.row).collect();
    let mut result = serialize_last_rows(&rows, HIDE_ALL);
    let shown = result.row_count;
    if total > shown as u64 {
        result.text = format!(
            "Showing the newest {shown} of {total} timeline entries, oldest first. The earlier ones are left out.\n{}",
            result.text
        );
    }
    result.text = saying_what_is_hidden(&hidden, result.text);
    let named = (kind.named_as, said(kind.name_of(Some(&record), id)));
    let entries = PluralTemplate {
        one: "{{count}} entry",
        other: "{{count}} entries",
    };
    let label = Sentence::of(
        kind.words.timeline_read,
        vec![named.clone(), ("entries", counted(entries, shown))],
    );
    let table = (!cells.is_empty()).then(|| {
        ReadWidget::table(
            &Sentence::of(kind.words.timeline, vec![named]),
            &[
                Column::date("at", "When"),
                Column::text("type", "Type"),
                Column::text("author", "By"),
                Column::text("entry", "Entry"),
            ],
            cells,
        )
        .noting(text(&record, "title"))
    });
    Ok(ToolOutput::of(result, label, kind.page_of(id)).showing(table))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_is_named_by_its_number() {
        let record = |value: Value| value.as_object().cloned().unwrap_or_default();
        let incident = record(json!({ "incidentNumber": 42 }));
        assert_eq!(INCIDENT.name_of(Some(&incident), "id-1"), "#42");
        assert_eq!(INCIDENT.name_of(Some(&record(json!({}))), "id-1"), "id-1");
        assert_eq!(ALERT.name_of(None, "id-1"), "id-1");
    }
}
