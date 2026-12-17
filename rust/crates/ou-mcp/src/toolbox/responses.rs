//! Incidents and alerts: which there are, what one is about, and what was done about it, when and
//! by whom (`Common/Server/Utils/AI/Toolbox/{IncidentTools,AlertTools,TimelineTools}.ts`). The
//! records are read with the caller's permissions, so a private incident or alert, one whose
//! labels the caller does not reach, and anything of either, is read by whoever may open it alone.

use chrono::{DateTime, Duration, Utc};
use ou_ai::prompt_text;
use ou_db_pg::{InteractionProps, PgRow};
use ou_sandbox::js::utf16::utf16_slice;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::args::Args;
use super::citation::CitationTarget;
use super::error::ToolError;
use super::meaning::{self, Score, Terms};
use super::read::{
    between, moment, moment_text, number, object, pg_table, plain, round2, text, Page, Reader,
};
use super::serialize::{serialize_rows, Row, Serialized, HIDE_ALL};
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
};

impl Kind {
    /// The page of one record.
    fn page_of(&self, id: &str) -> CitationTarget {
        CitationTarget::page(self.view_page).with(self.id_key, id)
    }

    /// How a person names one: by its number, or its id when it has none.
    fn name_of(&self, record: Option<&PgRow>, id: &str) -> String {
        record
            .and_then(|record| text(record, self.number_key))
            .filter(|number| number != "0")
            .map_or_else(|| id.to_owned(), |number| format!("#{number}"))
    }
}

/// The text of `key` of a related record (`incidentSeverity.name`); `null` when there is none.
fn related(record: &PgRow, relation: &str, key: &str) -> Value {
    json!(record
        .get(relation)
        .and_then(Value::as_object)
        .and_then(|related| text(related, key)))
}

/// The names of a list of related records, joined; `null` when none has one.
fn related_names(record: &PgRow, relation: &str, in_label_order: bool) -> Value {
    let mut names: Vec<String> = record
        .get(relation)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .filter_map(|related| text(related, "name"))
        .collect();
    if in_label_order {
        names.sort_by(|a, b| natural_order(a, b));
    }
    match names.is_empty() {
        true => Value::Null,
        false => json!(names.join(", ")),
    }
}

/// Label names in the order they are listed everywhere (`Utils/LabelOrder`): without regard to
/// case, a run of digits by its number, so that `p2` comes before `p10`.
fn natural_order(a: &str, b: &str) -> std::cmp::Ordering {
    /// A name in pieces: text in lower case, or a number by its digits' count, then the digits.
    fn pieces(name: &str) -> Vec<(bool, usize, String)> {
        let mut pieces: Vec<(bool, usize, String)> = Vec::new();
        for c in name.chars().flat_map(char::to_lowercase) {
            let is_digit = c.is_ascii_digit();
            match pieces.last_mut() {
                Some((digits, _, piece)) if *digits == is_digit => piece.push(c),
                _ => pieces.push((is_digit, 0, c.to_string())),
            }
        }
        for (digits, length, piece) in &mut pieces {
            if *digits {
                let trimmed = piece.trim_start_matches('0').to_owned();
                *length = trimmed.len();
                *piece = trimmed;
            }
        }
        // Digits come before letters, as they do in a collation.
        pieces
            .into_iter()
            .map(|(digits, length, piece)| (!digits, length, piece))
            .collect()
    }
    pieces(a).cmp(&pieces(b)).then_with(|| a.cmp(b))
}

/// A person by their name, or by their address when they gave none.
fn person(record: &PgRow, relation: &str) -> Value {
    match related(record, relation, "name") {
        Value::Null => related(record, relation, "email"),
        name => name,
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

/// The names of the record's owner teams and of its owners, as far as the caller may read them.
async fn owners(read: Reader<'_>, kind: &Kind, id: &str) -> Result<(Value, Value), ToolError> {
    let query = json!({ kind.id_key: id, "projectId": read.project_id() });
    let page = Page::first(kind.max_owners);
    let (teams, users) = futures::join!(
        read.records(
            kind.owner_teams,
            query.clone(),
            json!({ "_id": true, "team": { "name": true } }),
            json!({}),
            page,
        ),
        read.records(
            kind.owner_users,
            query,
            json!({ "_id": true, "user": { "name": true, "email": true } }),
            json!({}),
            page,
        ),
    );
    let joined = |names: Vec<Value>| {
        let names: Vec<&str> = names.iter().filter_map(Value::as_str).collect();
        match names.is_empty() {
            true => Value::Null,
            false => json!(names.join(", ")),
        }
    };
    Ok((
        joined(
            teams?
                .iter()
                .map(|owner| related(owner, "team", "name"))
                .collect(),
        ),
        joined(users?.iter().map(|owner| person(owner, "user")).collect()),
    ))
}

/// A row's fields that an incident and an alert both have, in the order they are written.
fn common_fields(kind: &Kind, record: &PgRow) -> Row {
    let value = |key: &str| plain(record, key).cloned().unwrap_or(Value::Null);
    vec![
        ("id", value("_id")),
        (kind.number_key, value(kind.number_key)),
        ("title", value("title")),
        ("state", related(record, kind.state_key, "name")),
        ("severity", related(record, kind.severity_key, "name")),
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
    if let Some(incident) = &incident {
        let (teams, users) = owners(read, kind, id).await?;
        let value = |key: &str| plain(incident, key).cloned().unwrap_or(Value::Null);
        let created_at = moment_text(incident, "createdAt");
        let mut row = common_fields(kind, incident);
        row.insert(3, ("description", value("description")));
        row.extend([
            ("createdAt", created_at.clone()),
            ("ownerTeams", teams),
            ("ownerUsers", users),
            (
                "affectedMonitors",
                related_names(incident, "monitors", false),
            ),
            // A burn-rate incident has no monitors: its SLO is what it is about.
            (
                "affectedSlos",
                related_names(incident, "serviceLevelObjectives", false),
            ),
            ("labels", related_names(incident, "labels", true)),
            ("rootCause", value("rootCause")),
            ("remediationNotes", value("remediationNotes")),
            ("postmortemNote", value("postmortemNote")),
            // Where to start reading the affected services' telemetry.
            ("telemetryWindowStart", created_at),
        ]);
        rows.push(row);
    }
    Ok(ToolOutput::of(
        serialize_rows(&rows, HIDE_ALL),
        format!("Incident {}", kind.name_of(incident.as_ref(), id)),
        kind.page_of(id),
    ))
}

/// `query_alerts` with an `alertId`: one alert, with what it is about and whose it is.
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
        }),
    )
    .await?;
    let mut rows: Vec<Row> = Vec::new();
    if let Some(alert) = &alert {
        let (teams, users) = owners(read, kind, id).await?;
        let mut row = common_fields(kind, alert);
        row.insert(
            3,
            (
                "description",
                plain(alert, "description").cloned().unwrap_or(Value::Null),
            ),
        );
        row.extend([
            ("monitor", related(alert, "monitor", "name")),
            (
                "slos",
                related_names(alert, "serviceLevelObjectives", false),
            ),
            ("createdAt", moment_text(alert, "createdAt")),
            ("ownerTeams", teams),
            ("ownerUsers", users),
        ]);
        rows.push(row);
    }
    Ok(ToolOutput::of(
        serialize_rows(&rows, HIDE_ALL),
        format!("Alert {}", kind.name_of(alert.as_ref(), id)),
        kind.page_of(id),
    ))
}

/// Which records a list holds, by their state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StateFilter {
    Active,
    Resolved,
    Any,
}

/// A page of the newest records of `kind`, and how many there are in all.
struct Listed {
    records: Vec<PgRow>,
    total: u64,
    skip: i64,
    /// How many hours back the list reaches; none when it has no window.
    hours: Option<i64>,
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
    let limit = args.number("limit", 10, 1, 25);
    let skip = args.number("skip", 0, 0, 500);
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
    let total = read
        .service
        .count_by(
            pg_table(kind.table)?,
            query.clone(),
            None,
            &read.caller.props,
            false,
        )
        .await?
        .count;
    let records = read
        .records(
            kind.table,
            Value::Object(query),
            select,
            json!({ "createdAt": "DESC" }),
            Page {
                skip: u32::try_from(skip).unwrap_or(0),
                limit: u32::try_from(limit).unwrap_or(10),
            },
        )
        .await?;
    Ok(Listed {
        records,
        total,
        skip,
        hours,
    })
}

/// What a page of a longer list says before its rows: which rows these are, of how many.
fn say_which_rows(result: &mut Serialized, shown: usize, listed: &Listed) {
    if listed.total > shown as u64 && shown > 0 {
        result.text = format!(
            "Showing rows {}\u{2013}{} of {} total. Pass skip to page further.\n{}",
            listed.skip + 1,
            listed.skip + shown as i64,
            listed.total,
            result.text
        );
    }
}

/// `query_incidents`: the newest incidents by state, or one of them in full.
pub(super) async fn query_incidents(
    read: Reader<'_>,
    args: Args<'_>,
) -> Result<ToolOutput, ToolError> {
    if let Some(id) = args.string("incidentId") {
        return one_incident(read, id).await;
    }
    let filter = match args.string("state").unwrap_or("any") {
        "active" => StateFilter::Active,
        "resolved" => StateFilter::Resolved,
        "any" => StateFilter::Any,
        other => {
            return Err(ToolError::bad_data(format!(
                "Invalid state: {other}. Use one of: active, resolved, any."
            )))
        }
    };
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
    let total = listed.total;
    if total > 0 && rows.is_empty() && listed.skip > 0 {
        // Paged past the end: say where it is, rather than show nothing.
        result.text = format!(
            "No rows at skip={}; there are {total} total. Lower skip to page back.\n{}",
            listed.skip, result.text
        );
    } else {
        say_which_rows(&mut result, rows.len(), &listed);
    }
    let what = match filter {
        StateFilter::Active => "Active incidents",
        StateFilter::Resolved => "Resolved incidents",
        StateFilter::Any => "Incidents",
    };
    let label = match listed.hours {
        Some(hours) => format!("{what}, last {hours}h ({total} total)"),
        None => format!("{what} ({total} total)"),
    };
    Ok(ToolOutput::of(
        result,
        label,
        CitationTarget::page(kind.list_page),
    ))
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
    let filter = match args
        .string("state")
        .map(str::to_lowercase)
        .unwrap_or_default()
        .as_str()
    {
        "active" => StateFilter::Active,
        "resolved" => StateFilter::Resolved,
        _ => StateFilter::Any,
    };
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
                ("monitor", related(alert, "monitor", "name")),
                (
                    "slos",
                    related_names(alert, "serviceLevelObjectives", false),
                ),
                ("createdAt", moment_text(alert, "createdAt")),
            ]);
            row
        })
        .collect();
    let mut result = serialize_rows(&rows, HIDE_ALL);
    say_which_rows(&mut result, rows.len(), &listed);
    let what = match filter {
        StateFilter::Active => "Active alerts",
        StateFilter::Resolved => "Resolved alerts",
        StateFilter::Any => "Alerts",
    };
    let window = listed
        .hours
        .map_or_else(String::new, |hours| format!(", last {hours}h"));
    let count = match listed.total > rows.len() as u64 {
        true => format!("{} of {}", rows.len(), listed.total),
        false => format!("{} found", rows.len()),
    };
    Ok(ToolOutput::of(
        result,
        format!("{what}{window} ({count})"),
        CitationTarget::page(kind.list_page),
    ))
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
            label: format!("{} search (no query)", kind.noun),
            target: None,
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
        .filter(|(record, score)| score.is_match() || holds_typed(record))
        .collect();
    matches.sort_by(|a, b| b.1.similarity.total_cmp(&a.1.similarity));
    matches.truncate(limit);

    let rows: Vec<Row> = matches
        .into_iter()
        .map(|(record, score)| {
            let mut row = common_fields(kind, record);
            if kind.table == "Alert" {
                row.push(("monitor", related(record, "monitor", "name")));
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
    let label = format!("{} search \"{question}\" ({} found)", kind.noun, rows.len());
    Ok(ToolOutput::of(
        result,
        label,
        CitationTarget::page(kind.list_page),
    ))
}

/// An entry of a timeline.
struct Entry {
    at: Option<DateTime<Utc>>,
    row: Row,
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
                ("author", person(record, author)),
                ("entry", entry),
            ],
        }
    }
}

/// `get_incident_timeline` and `get_alert_timeline`: the state changes, notes and feed of one
/// record in one list, the newest of them, oldest first.
pub(super) async fn timeline(
    read: Reader<'_>,
    args: Args<'_>,
    kind: &'static Kind,
) -> Result<ToolOutput, ToolError> {
    let nothing = |said: String, label: String| ToolOutput {
        result: Serialized {
            text: said,
            row_count: 0,
            redaction_count: 0,
            is_truncated: false,
        },
        label,
        target: None,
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
            format!("{} timeline (no {noun} id)", kind.noun),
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
            format!("{} timeline (not found)", kind.noun),
        ));
    };

    let page = Page::first(u32::try_from(limit).unwrap_or(50));
    let newest_first = json!({ "createdAt": "DESC" });
    let of_this = |more: Value| {
        let mut query = object(json!({ kind.id_key: id, "projectId": read.project_id() }));
        query.extend(object(more));
        Value::Object(query)
    };
    let author = json!({ "name": true, "email": true });
    let changes = read.records(
        kind.timeline,
        of_this(json!({})),
        json!({
            "_id": true,
            "createdAt": true,
            "startsAt": true,
            "rootCause": true,
            kind.timeline_state: { "name": true },
            "createdByUser": author,
        }),
        newest_first.clone(),
        page,
    );
    let internal = read.records(
        kind.internal_notes,
        of_this(json!({})),
        json!({ "_id": true, "note": true, "createdAt": true, "createdByUser": author }),
        newest_first.clone(),
        page,
    );
    let public = async {
        match kind.public_notes {
            // Published ones: one waiting for approval was told to nobody.
            Some(table) => {
                read.records(
                    table,
                    of_this(json!({ "isPublished": true })),
                    json!({
                        "_id": true,
                        "note": true,
                        "createdAt": true,
                        "postedAt": true,
                        "createdByUser": author,
                    }),
                    newest_first.clone(),
                    page,
                )
                .await
            }
            None => Ok(Vec::new()),
        }
    };
    let feed = read.records(
        kind.feed,
        of_this(json!({
            kind.feed_event_key: { "_type": "IncludesNone", "value": kind.told_already },
        })),
        json!({
            "_id": true,
            "feedInfoInMarkdown": true,
            kind.feed_event_key: true,
            "createdAt": true,
            "postedAt": true,
            "user": author,
        }),
        newest_first.clone(),
        page,
    );
    let (changes, internal, public, feed) = futures::join!(changes, internal, public, feed);

    let note = |record: &PgRow| plain(record, "note").cloned().unwrap_or(Value::Null);
    let mut entries: Vec<Entry> = Vec::new();
    entries.extend(changes?.iter().map(|change| {
        let state = related(change, kind.timeline_state, "name");
        let state = state.as_str().unwrap_or("(unknown)");
        let said = match text(change, "rootCause") {
            Some(cause) => format!("State changed to {state}. Root cause: {cause}"),
            None => format!("State changed to {state}"),
        };
        Entry::new(
            change,
            &["startsAt", "createdAt"],
            "state-change",
            "createdByUser",
            json!(said),
        )
    }));
    entries.extend(internal?.iter().map(|record| {
        Entry::new(
            record,
            &["createdAt"],
            "internal-note",
            "createdByUser",
            note(record),
        )
    }));
    entries.extend(public?.iter().map(|record| {
        Entry::new(
            record,
            &["postedAt", "createdAt"],
            "public-note",
            "createdByUser",
            note(record),
        )
    }));
    entries.extend(feed?.iter().map(|event| {
        let mut entry = Entry::new(
            event,
            &["postedAt", "createdAt"],
            "feed",
            "user",
            plain(event, "feedInfoInMarkdown")
                .cloned()
                .unwrap_or(Value::Null),
        );
        entry.row.push((
            "eventType",
            plain(event, kind.feed_event_key)
                .cloned()
                .unwrap_or(Value::Null),
        ));
        entry
    }));

    let fetched = entries.len();
    entries.sort_by(|a, b| b.at.cmp(&a.at));
    entries.truncate(usize::try_from(limit).unwrap_or(50));
    entries.reverse();
    let rows: Vec<Row> = entries.into_iter().map(|entry| entry.row).collect();
    let mut result = serialize_rows(&rows, HIDE_ALL);
    if fetched > rows.len() {
        result.text = format!(
            "Showing the newest {} of {fetched} fetched timeline entries (each source capped at {limit}), oldest first.\n{}",
            rows.len(),
            result.text
        );
    }
    let label = format!(
        "{} {} timeline ({} {})",
        kind.noun,
        kind.name_of(Some(&record), id),
        rows.len(),
        match rows.len() {
            1 => "entry",
            _ => "entries",
        }
    );
    Ok(ToolOutput::of(result, label, kind.page_of(id)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_listed_in_natural_order() {
        let mut names = ["p10", "Payments", "p2", "api", "P1"];
        names.sort_by(|a, b| natural_order(a, b));
        assert_eq!(names, ["api", "P1", "p2", "p10", "Payments"]);
    }

    #[test]
    fn a_record_is_named_by_its_number() {
        let record = |value: Value| value.as_object().cloned().unwrap_or_default();
        let incident = record(json!({ "incidentNumber": 42 }));
        assert_eq!(INCIDENT.name_of(Some(&incident), "id-1"), "#42");
        assert_eq!(INCIDENT.name_of(Some(&record(json!({}))), "id-1"), "id-1");
        assert_eq!(ALERT.name_of(None, "id-1"), "id-1");
    }
}
