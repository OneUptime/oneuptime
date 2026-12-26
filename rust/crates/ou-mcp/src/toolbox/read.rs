//! What a tool reads a project through, as its caller: the records through [`PgService`] with the
//! caller's permissions, and the telemetry through the analytics routes the dashboard reads, in
//! process, with the caller's credential. So a tool reads what the caller may open in the
//! dashboard, and nothing more: the labels, the owned records and the private incidents and
//! alerts are weighed where every other read weighs them.

use chrono::{DateTime, Utc};
use futures::stream::{self, StreamExt, TryStreamExt};
use http::HeaderMap;
use ou_ai::code_host_commits::CodeHostCommits;
use ou_ai::code_task::RepositoryReaders;
use ou_analytics_api::AnalyticsApiState;
use ou_db_pg::{find_table, InteractionProps, PgRow, PgService};
use ou_sandbox::js::value::string_to_number;
use ou_schema_ir::find_ch_table;
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use super::ai_only::StatusPageAddresses;
use super::args::{iso, parse_date, Args};
use super::error::ToolError;
use crate::api_client::McpApiClient;
use crate::caller::{header_map, ToolCaller};

/// How many counts one tool asks the database for at a time.
const COUNTS_AT_ONCE: usize = 4;

/// A page of rows a tool asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Page {
    pub(crate) skip: u32,
    pub(crate) limit: u32,
}

impl Page {
    /// The first `limit` rows.
    pub(crate) const fn first(limit: u32) -> Self {
        Self { skip: 0, limit }
    }

    /// The rows the arguments `limit` and `skip` ask for: `usual` of them when they do not say,
    /// at most `most`, and after 500 others at most.
    pub(crate) fn asked(args: &Args<'_>, usual: u32, most: u32) -> Self {
        let number = |key: &str, usual: u32, least: u32, most: u32| {
            u32::try_from(args.number(key, usual.into(), least.into(), most.into()))
                .unwrap_or(usual)
        };
        Self {
            skip: number("skip", 0, 0, 500),
            limit: number("limit", usual, 1, most),
        }
    }

    /// How a label counts the `shown` rows of this page of `total`: "3 found", or "10 of 34" of
    /// more than the page holds.
    pub(crate) fn count_words(shown: usize, total: u64) -> String {
        match total > shown as u64 {
            true => format!("{shown} of {total}"),
            false => format!("{shown} found"),
        }
    }

    /// `text`, the `shown` rows of a page of `total`, after a sentence that says which rows these
    /// are and how the next are read; past the last of them, how many there are. A page that is
    /// all there is needs none.
    pub(crate) fn saying_which_rows(self, shown: usize, total: u64, text: &str) -> String {
        let skip = u64::from(self.skip);
        let shown = shown as u64;
        match shown {
            _ if total <= shown => text.to_owned(),
            0 => format!(
                "No rows at skip={skip}; there are {total} total. Lower skip to page back.\n{text}"
            ),
            _ => format!(
                "Showing rows {}\u{2013}{} of {total} total. Pass skip to page further.\n{text}",
                skip + 1,
                skip + shown,
            ),
        }
    }
}

/// What a tool reads through, and as whom.
#[derive(Clone, Copy)]
pub(crate) struct Reader<'a> {
    pub(crate) service: &'a PgService,
    /// The server's routes; a run of OneUptime AI's has none to send a credential to.
    pub(crate) api: Option<&'a dyn McpApiClient>,
    /// The telemetry's store, for what no route answers.
    pub(crate) analytics: Option<&'a AnalyticsApiState>,
    /// The database that says what a resource's telemetry is told by, for a route that does not
    /// look it up itself.
    pub(crate) pool: Option<&'a PgPool>,
    /// Where this installation serves its status pages, when it is known.
    pub(crate) status_pages: Option<&'a StatusPageAddresses>,
    /// What repositories' histories are opened with, when this server reads them.
    pub(crate) code_commits: Option<&'a CodeHostCommits>,
    /// What repositories' files are read with, when this server reads them.
    pub(crate) code_readers: Option<&'a RepositoryReaders>,
    pub(crate) caller: &'a ToolCaller,
}

impl Reader<'_> {
    /// The project the tool reads.
    pub(crate) fn project_id(&self) -> &str {
        &self.caller.project_id
    }

    /// The telemetry's store: what is read in it is held to the caller by the tool that reads it
    /// ([`AnalyticsApiState::read_scope_of`]).
    pub(crate) fn analytics(&self) -> Result<&AnalyticsApiState, ToolError> {
        self.analytics.ok_or_else(|| {
            ToolError::bad_data("This server has no telemetry store to read. Nothing was read.")
        })
    }

    /// The caller's credential, as the headers of a request.
    pub(crate) fn credential(&self) -> Result<HeaderMap, ToolError> {
        header_map(&self.caller.headers)
            .ok_or_else(|| ToolError::bad_data("The credential cannot be sent."))
    }

    /// What the route `path` answers the caller for `body`.
    pub(crate) async fn post(&self, path: &str, body: Value) -> Result<Value, ToolError> {
        let api = self.api.ok_or_else(|| {
            ToolError::bad_data("This server has no telemetry to read here. Nothing was read.")
        })?;
        let response = api
            .post_json(path, body, &self.caller.headers)
            .await
            .map_err(ToolError::bad_data)?;
        if response.is_success() {
            Ok(response.body)
        } else {
            Err(ToolError::from_route(&response))
        }
    }

    /// The rows of the telemetry model `table` that `query` matches and the caller may read
    /// (Node's `AnalyticsDatabaseService.findBy`), with the columns of `select`.
    pub(crate) async fn telemetry(
        &self,
        table: &str,
        query: Value,
        select: &[&str],
        sort: Value,
        page: Page,
    ) -> Result<Vec<Map<String, Value>>, ToolError> {
        let route = route_of(table)?;
        let select: Map<String, Value> = select
            .iter()
            .map(|column| ((*column).to_owned(), json!(true)))
            .collect();
        let Page { skip, limit } = page;
        let answer = self
            .post(
                &format!("{route}/get-list?skip={skip}&limit={limit}"),
                json!({ "query": query, "select": select, "sort": sort }),
            )
            .await?;
        Ok(rows_of(&answer, "data"))
    }

    /// The telemetry model `table`, as far as the caller may read it, put together as
    /// `aggregate_by` says (Node's `AnalyticsDatabaseService.aggregateBy`).
    pub(crate) async fn aggregate(
        &self,
        table: &str,
        aggregate_by: Value,
    ) -> Result<Value, ToolError> {
        self.post(
            &format!("{}/aggregate", route_of(table)?),
            json!({ "aggregateBy": aggregate_by }),
        )
        .await
    }

    /// The records of `table` that `query` matches and the caller may read (Node's `findBy` with
    /// the caller's props).
    pub(crate) async fn records(
        &self,
        table: &str,
        query: Value,
        select: Value,
        sort: Value,
        page: Page,
    ) -> Result<Vec<PgRow>, ToolError> {
        let found = self
            .service
            .find_by(
                pg_table(table)?,
                object(query),
                Some(&object(select)),
                Some(&object(sort)),
                u64::from(page.skip),
                page.limit,
                &self.caller.props,
                false,
            )
            .await?;
        Ok(found.rows)
    }

    /// The records of `table` that `query` matches in the caller's project, read as OneUptime
    /// itself: what decides how something the caller may read is told, such as whether anything
    /// still checks the monitor a status page shows. None of it is told as it stands.
    pub(crate) async fn records_as_oneuptime(
        &self,
        table: &str,
        query: Value,
        select: Value,
        sort: Value,
        page: Page,
    ) -> Result<Vec<PgRow>, ToolError> {
        let found = self
            .service
            .find_by(
                pg_table(table)?,
                self.in_project(query),
                Some(&object(select)),
                Some(&object(sort)),
                u64::from(page.skip),
                page.limit,
                &InteractionProps::root(),
                false,
            )
            .await?;
        Ok(found.rows)
    }

    /// `query` in the caller's project alone: OneUptime itself reads every project.
    fn in_project(&self, query: Value) -> Map<String, Value> {
        let mut query = object(query);
        query.insert("projectId".to_owned(), json!(self.project_id()));
        query
    }

    /// How many records of `table` `query` matches and the caller may read (Node's `countBy`).
    pub(crate) async fn count(
        &self,
        table: &str,
        query: Map<String, Value>,
    ) -> Result<u64, ToolError> {
        let counted = self
            .service
            .count_by(pg_table(table)?, query, None, &self.caller.props, false)
            .await?;
        Ok(counted.count)
    }

    /// How many records of `table` `query` matches in the caller's project, as OneUptime itself
    /// counts them ([`Self::records_as_oneuptime`]).
    pub(crate) async fn count_as_oneuptime(
        &self,
        table: &str,
        query: Value,
    ) -> Result<u64, ToolError> {
        let root = InteractionProps::root();
        let counted = self
            .service
            .count_by(pg_table(table)?, self.in_project(query), None, &root, false)
            .await?;
        Ok(counted.count)
    }

    /// How many records of `table` that `query` matches and the caller may read name each of
    /// `ids` by `key`, in the order of `ids`.
    pub(crate) async fn count_of_each(
        &self,
        table: &str,
        key: &str,
        ids: &[String],
        query: Value,
    ) -> Result<Vec<u64>, ToolError> {
        let query = self.in_project(query);
        let mut queries = Vec::with_capacity(ids.len());
        for id in ids {
            let mut query = query.clone();
            query.insert(key.to_owned(), json!(id));
            queries.push(query);
        }
        stream::iter(queries)
            .map(|query| self.count(table, query))
            .buffered(COUNTS_AT_ONCE)
            .try_collect()
            .await
    }

    /// The names of whoever owns the record `id`, teams and people, `most` of each: out of the
    /// tables of its teams and of its people, which name it by `key`. Who may read the record may
    /// not always read whose it is: what the caller may not is named in `hidden`.
    pub(crate) async fn owners(
        &self,
        [teams, people]: [&str; 2],
        key: &str,
        id: &str,
        most: u32,
        hidden: &mut Vec<&'static str>,
    ) -> Result<(Option<String>, Option<String>), ToolError> {
        let query = json!({ key: id, "projectId": self.project_id() });
        let page = Page::first(most);
        let (teams, people) = futures::join!(
            self.records(
                teams,
                query.clone(),
                json!({ "_id": true, "team": { "name": true } }),
                json!({}),
                page,
            ),
            self.records(
                people,
                query,
                json!({ "_id": true, "user": { "name": true, "email": true } }),
                json!({}),
                page,
            ),
        );
        let teams = part(teams, "owner teams", hidden)?
            .iter()
            .filter_map(|owner| related(owner, "team", "name"))
            .collect();
        let people = part(people, "owner users", hidden)?
            .iter()
            .filter_map(|owner| person(owner, "user"))
            .collect();
        Ok((joined(teams), joined(people)))
    }
}

/// Where the server answers for the telemetry model `table`.
fn route_of(table: &str) -> Result<String, ToolError> {
    find_ch_table(table)
        .and_then(|table| table.crud_api_path)
        .map(|path| format!("/api{path}"))
        .ok_or_else(|| ToolError::bad_data(format!("{table} cannot be read.")))
}

/// What a read of one part of an answer found; nothing when the caller may not read that part,
/// which is then named in `hidden`: the rest is theirs to read all the same.
pub(crate) fn part<T: Default>(
    found: Result<T, ToolError>,
    name: &'static str,
    hidden: &mut Vec<&'static str>,
) -> Result<T, ToolError> {
    match found {
        Err(error) if error.is_not_allowed() => {
            hidden.push(name);
            Ok(T::default())
        }
        found => found,
    }
}

/// `text` after a sentence naming what of it its reader may not read, which would be taken for
/// missing otherwise.
pub(crate) fn saying_what_is_hidden(hidden: &[&str], text: String) -> String {
    match hidden.is_empty() {
        true => text,
        false => format!(
            "Left out, because this reader has no permission to read them: {}.\n{text}",
            hidden.join(", ")
        ),
    }
}

/// The text of `key` of the record `relation` names (`incidentSeverity.name`); none without one.
pub(crate) fn related(record: &PgRow, relation: &str, key: &str) -> Option<String> {
    text(record.get(relation)?.as_object()?, key)
}

/// The person `relation` names: by their name, or by their address when they gave none.
pub(crate) fn person(record: &PgRow, relation: &str) -> Option<String> {
    related(record, relation, "name").or_else(|| related(record, relation, "email"))
}

/// The ids of `records`, one for each.
pub(crate) fn ids_of(records: &[PgRow]) -> Vec<String> {
    records
        .iter()
        .map(|record| text(record, "_id").unwrap_or_default())
        .collect()
}

/// The names of the records a list names, in their order.
fn names_of(record: &PgRow, relation: &str) -> Vec<String> {
    record
        .get(relation)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .filter_map(|related| text(related, "name"))
        .collect()
}

/// Names as a sentence lists them; none of none.
fn joined(names: Vec<String>) -> Option<String> {
    (!names.is_empty()).then(|| names.join(", "))
}

/// The names of the records a list names, joined; none when none has one.
pub(crate) fn related_names(record: &PgRow, relation: &str) -> Option<String> {
    joined(names_of(record, relation))
}

/// [`related_names`] of labels, in the order labels are listed everywhere
/// (`Utils/LabelOrder`).
pub(crate) fn natural_names(record: &PgRow, relation: &str) -> Option<String> {
    let mut names = names_of(record, relation);
    names.sort_by(|a, b| natural_order(a, b));
    joined(names)
}

/// Names without regard to case, a run of digits by its number: `p2` comes before `p10`.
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

/// A filter that takes what holds `words`, in any case (`QueryHelper.search`).
pub(crate) fn contains(words: &str) -> Value {
    json!({ "_type": "Search", "value": words })
}

/// A filter that takes any of `ids` (`QueryHelper.any`).
pub(crate) fn any_of(ids: &[String]) -> Value {
    json!({ "_type": "Includes", "value": ids })
}

/// The table `name` of the schema.
pub(crate) fn pg_table(name: &str) -> Result<&'static ou_schema_ir::PgTableDescriptor, ToolError> {
    find_table(name).ok_or_else(|| ToolError::bad_data(format!("{name} cannot be read.")))
}

/// The fields of a JSON object; none for anything else.
pub(crate) fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(fields) => fields,
        _ => Map::new(),
    }
}

/// The objects of the list `key` of an answer.
pub(crate) fn rows_of(answer: &Value, key: &str) -> Vec<Map<String, Value>> {
    answer
        .get(key)
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(Value::as_object)
                .cloned()
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
}

/// A row's value without the wrapper the API sends an id, a date or a number in
/// (`{"_type": "ObjectID", "value": ...}`).
pub(crate) fn plain<'a>(row: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    let value = row.get(key)?;
    let value = match value {
        Value::Object(wrapped) if wrapped.contains_key("_type") => wrapped.get("value")?,
        _ => value,
    };
    (!value.is_null()).then_some(value)
}

/// A row's value, without its wrapper; `null` when it has none.
pub(crate) fn value_of(row: &Map<String, Value>, key: &str) -> Value {
    plain(row, key).cloned().unwrap_or(Value::Null)
}

/// Whether a row's flag is set.
pub(crate) fn is_set(row: &Map<String, Value>, key: &str) -> bool {
    plain(row, key).and_then(Value::as_bool) == Some(true)
}

/// A row's text; a number as it is written. None when it has none, or an empty one.
pub(crate) fn text(row: &Map<String, Value>, key: &str) -> Option<String> {
    match plain(row, key)? {
        Value::String(text) if text.is_empty() => None,
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// A row's number, as JavaScript's `Number` reads what a row holds: a number, or the text of one,
/// as ClickHouse sends a 64-bit one.
pub(crate) fn number(row: &Map<String, Value>, key: &str) -> Option<f64> {
    match plain(row, key)? {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => Some(string_to_number(text)),
        _ => None,
    }
    .filter(|number| number.is_finite())
}

/// A moment, however a store writes it: ISO 8601, ClickHouse's or PostgreSQL's text.
pub(crate) fn moment(value: &Value) -> Option<DateTime<Utc>> {
    let text = value.as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    // A date and time with no offset is UTC, as both databases keep them.
    let normalized = text.replacen(' ', "T", 1);
    let has_offset = normalized
        .get(10..)
        .is_some_and(|time| time.contains(['Z', '+', '-']));
    let has_time = normalized.contains('T');
    parse_date(&match (has_time, has_offset) {
        (true, false) => format!("{normalized}Z"),
        _ => normalized,
    })
}

/// A row's moment, as JavaScript writes one (`toISOString`); `null` when it has none.
pub(crate) fn moment_text(row: &Map<String, Value>, key: &str) -> Value {
    plain(row, key)
        .and_then(moment)
        .map_or(Value::Null, |at| json!(iso(at)))
}

/// A moment as the API's filters take one.
pub(crate) fn wire_date(at: DateTime<Utc>) -> Value {
    json!({ "_type": "DateTime", "value": iso(at) })
}

/// A filter that takes what is between two moments, both included (`InBetween`).
pub(crate) fn between(start: DateTime<Utc>, end: DateTime<Utc>) -> Value {
    json!({ "_type": "InBetween", "startValue": wire_date(start), "endValue": wire_date(end) })
}

/// JavaScript's `Math.round(n * 100) / 100`.
pub(crate) fn round2(number: f64) -> f64 {
    (number * 100.0 + 0.5).floor() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_moment_is_read_however_a_store_writes_it() {
        for text in [
            "2026-01-02T03:04:05.678Z",
            "2026-01-02 03:04:05.678",
            "2026-01-02 03:04:05.678+00:00",
            "2026-01-02T05:04:05.678+02:00",
        ] {
            assert_eq!(
                moment(&json!(text)).map(iso).as_deref(),
                Some("2026-01-02T03:04:05.678Z"),
                "{text}"
            );
        }
        for nothing in [json!(""), json!("soon"), json!(5), Value::Null] {
            assert_eq!(moment(&nothing), None, "{nothing}");
        }
    }

    #[test]
    fn a_rows_values_come_without_their_wrappers() {
        let row = object(json!({
            "id": { "_type": "ObjectID", "value": "a1" },
            "time": { "_type": "DateTime", "value": "2026-01-02 03:04:05" },
            "duration": "1500000",
            "statusCode": 2,
            "empty": "",
            "none": null
        }));
        assert_eq!(text(&row, "id").as_deref(), Some("a1"));
        assert_eq!(moment_text(&row, "time"), json!("2026-01-02T03:04:05.000Z"));
        assert_eq!(number(&row, "duration"), Some(1_500_000.0));
        assert_eq!(number(&row, "statusCode"), Some(2.0));
        for key in ["empty", "none", "missing"] {
            assert_eq!(text(&row, key), None, "{key}");
            assert_eq!(moment_text(&row, key), Value::Null, "{key}");
        }
    }

    #[test]
    fn labels_are_listed_in_natural_order() {
        let record = object(json!({
            "labels": [
                { "name": "p10" }, { "name": "Payments" }, { "name": "p2" }, { "name": "" },
                { "name": "alpha" },
            ],
            "monitor": { "name": "Checkout" },
        }));
        assert_eq!(
            natural_names(&record, "labels").as_deref(),
            Some("alpha, p2, p10, Payments")
        );
        assert_eq!(
            related_names(&record, "labels").as_deref(),
            Some("p10, Payments, p2, alpha")
        );
        assert_eq!(related_names(&record, "monitors"), None);
        assert_eq!(
            related(&record, "monitor", "name").as_deref(),
            Some("Checkout")
        );
        assert_eq!(related(&record, "monitor", "type"), None);
    }

    #[test]
    fn numbers_round_as_javascript_rounds_them() {
        for (number, wanted) in [(1.005, 1.0), (2.345, 2.35), (0.0, 0.0), (-1.555, -1.55)] {
            assert_eq!(round2(number), wanted, "{number}");
        }
    }
}
