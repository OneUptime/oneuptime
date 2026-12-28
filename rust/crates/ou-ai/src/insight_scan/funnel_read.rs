//! A product analytics funnel, read as a RUM application's Funnels page reads one (Node's
//! `RumProductAnalyticsEventReadService.getFunnel`, with `PathSpelling`'s page matching): of the
//! people who did the first step in a range, how many then did each next step in order, each
//! within the funnel's window of their first step - so the later steps may fall after the
//! range, up to now.
//!
//! A person is the signed-in user a session named, else the browser it came from: every session
//! is folded first, and takes the user any of its events named, so a funnel whose first step
//! came before sign-in and whose last after it is one person's. For every person, each of their
//! first [`PRODUCT_ANALYTICS_FUNNEL_MAX_STARTS`] first-step times starts a chain; each next step
//! is the earliest time of that step after the previous one (strictly after, when the two steps
//! are the same event) and inside the window, and the person counts as far as their best chain
//! got. One statement, pinned to one project and one application, every value bound.

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_ch::{ChParamType, ClickHouseClient, ParamOptions, Statement};
use serde_json::{json, Value};
use uuid::Uuid;

use super::clickhouse_time;
use super::rum_ux::{interactive_read_settings, read_finite_number};

/// The most first-step times of one person tried as a funnel's start
/// (`PRODUCT_ANALYTICS_FUNNEL_MAX_STARTS`).
pub const PRODUCT_ANALYTICS_FUNNEL_MAX_STARTS: u64 = 100;
/// The most times of each later step read for one person
/// (`PRODUCT_ANALYTICS_FUNNEL_MAX_TIMES_PER_STEP`).
pub const PRODUCT_ANALYTICS_FUNNEL_MAX_TIMES_PER_STEP: u64 = 1000;
/// The longest a session lasts (`SESSION_REPLAY_MAX_SESSION_MS`): how far past a range's edges
/// the rows that name a session's user are read.
pub const SESSION_REPLAY_MAX_SESSION_MS: i64 = 4 * 60 * 60 * 1000;

/// The person of a session that named a user, and of one that named only its browser
/// (`PRODUCT_ANALYTICS_IDENTIFIED_PREFIX`, `PRODUCT_ANALYTICS_VISITOR_PREFIX`).
const PERSON_KEY_SQL: &str = "if(paUserKey != '', concat('u:', paUserKey), if(paVisitorId != '', concat('v:', paVisitorId), ''))";

/// `ProductAnalyticsEventKind.Session`, named "".
pub const EVENT_KIND_SESSION: &str = "session";
/// `ProductAnalyticsEventKind.Page`, named by its path.
pub const EVENT_KIND_PAGE: &str = "page";
/// `ProductAnalyticsEventKind.Custom`, named as the app said.
pub const EVENT_KIND_CUSTOM: &str = "custom";

/// One event of a funnel (`ProductAnalyticsEventRef`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunnelEvent {
    pub kind: String,
    pub name: String,
}

/// One filter of a funnel's segment (`ProductAnalyticsSegmentFilter`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentFilter {
    /// `ProductAnalyticsEventField`.
    pub field: String,
    /// The property's key, for a property or a user property.
    pub key: String,
    pub value: String,
}

/// A saved funnel's definition, as the read routes take it
/// (`ProductAnalyticsFunnelDefinition`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunnelDefinition {
    pub steps: Vec<FunnelEvent>,
    pub window_ms: i64,
    pub filters: Vec<SegmentFilter>,
}

impl FunnelDefinition {
    /// The definition a saved funnel holds (`readProductAnalyticsFunnelDefinition`): none when
    /// it is not one the Funnels page could read.
    pub fn read(definition: &Value) -> Option<Self> {
        let kept = ou_model_hooks::rum_saved_views::read_definition(
            Some(&json!("funnel")),
            Some(definition),
        )
        .ok()?;
        let text = |value: &Value, key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        let steps = kept
            .get("steps")?
            .as_array()?
            .iter()
            .map(|step| FunnelEvent {
                kind: text(step, "kind"),
                name: text(step, "name"),
            })
            .collect();
        let filters = kept
            .get("filters")
            .and_then(Value::as_array)
            .map(|filters| {
                filters
                    .iter()
                    .map(|filter| SegmentFilter {
                        field: text(filter, "field"),
                        key: text(filter, "key"),
                        value: text(filter, "value"),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(Self {
            steps,
            window_ms: kept.get("windowMs")?.as_i64()?,
            filters,
        })
    }
}

/// One step of a funnel read (`ProductAnalyticsFunnelStepDto`'s part a detector reads).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunnelStepCount {
    pub kind: String,
    pub name: String,
    /// People who reached this step.
    pub people: u64,
}

/// One read of a funnel (`getFunnel`'s request).
#[derive(Debug, Clone, Copy)]
pub struct FunnelRead<'a> {
    pub project_id: Uuid,
    pub rum_application_id: Uuid,
    /// The range the first step is read in.
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    pub steps: &'a [FunnelEvent],
    pub filters: &'a [SegmentFilter],
    /// How long after the first step a person has to finish.
    pub window_ms: i64,
    pub now: DateTime<Utc>,
}

/* ---- Pages in one spelling (`PathSpelling`). ---- */

const PATH_SPELLING_OPEN: &str =
    "normalizeUTF8NFC(toValidUTF8(decodeURLComponent(replaceRegexpAll(";
const PATH_SPELLING_CLOSE: &str = r", '%([0-7][0-9A-Fa-f])', '%EF%BF%BF%\\1'))))";

/// Whether a text can be spelled more ways than one: an escape, or a character beyond ASCII
/// (`hasPathSpellings`).
pub fn has_path_spellings(text: &str) -> bool {
    text.chars()
        .any(|character| character == '%' || u32::from(character) >= 0x80)
}

/// `expression` in one spelling (`pathSpellingSql`): a column, never a value.
fn path_spelling_sql(expression: &str) -> String {
    format!("{PATH_SPELLING_OPEN}{expression}{PATH_SPELLING_CLOSE}")
}

/// Whether a stored path can be spelled more ways than one (`hasPathSpellingsSql`).
fn has_path_spellings_sql(expression: &str) -> String {
    format!("(position({expression}, '%') > 0 OR length({expression}) != lengthUTF8({expression}))")
}

/// "`expression` is the page `value` names", in any of its spellings (`samePathStatement`).
fn push_same_path(statement: &mut Statement, expression: &str, value: &str) {
    statement
        .push_sql("(")
        .push_sql(expression)
        .push_sql(" = ")
        .push_text_param(value, ParamOptions::plain());
    if has_path_spellings(value) {
        statement
            .push_sql(&format!(
                " OR ({} AND {} = ",
                has_path_spellings_sql(expression),
                path_spelling_sql(expression)
            ))
            .push_sql(PATH_SPELLING_OPEN)
            .push_text_param(value, ParamOptions::plain())
            .push_sql(PATH_SPELLING_CLOSE)
            .push_sql(")");
    }
    statement.push_sql(")");
}

/* ---- Statement pieces (`RumProductAnalyticsEventReadService`). ---- */

/// `scopeClause`: one project, one application.
fn push_scope(statement: &mut Statement, read: &FunnelRead<'_>) {
    statement
        .push_sql("projectId = ")
        .push_param(ChParamType::String, read.project_id.to_string())
        .push_sql(" AND rumApplicationId = ")
        .push_param(ChParamType::String, read.rum_application_id.to_string());
}

/// `timeWindow`.
fn push_time_window(statement: &mut Statement, start: DateTime<Utc>, end: DateTime<Utc>) {
    statement
        .push_sql(" AND time >= ")
        .push_param(ChParamType::DateTime64, clickhouse_time(start))
        .push_sql(" AND time <= ")
        .push_param(ChParamType::DateTime64, clickhouse_time(end));
}

/// `eventCondition`: a page view in any spelling of its page, any other event by its name.
fn push_event_condition(statement: &mut Statement, event: &FunnelEvent) {
    statement
        .push_sql("kind = ")
        .push_text_param(&event.kind, ParamOptions::plain())
        .push_sql(" AND ");
    if event.kind == EVENT_KIND_PAGE {
        push_same_path(statement, "name", &event.name);
    } else {
        statement
            .push_sql("name = ")
            .push_text_param(&event.name, ParamOptions::plain());
    }
}

/// `fieldValueStatement`: what a filter reads off one event; none for a field it does not know.
fn push_field_value(statement: &mut Statement, filter: &SegmentFilter) -> Result<(), String> {
    let column = match filter.field.as_str() {
        "deviceType" => "toString(deviceType)",
        "browser" => "toString(browserName)",
        "operatingSystem" => "toString(osName)",
        "country" => "toString(countryCode)",
        "appVersion" => "toString(appVersion)",
        "page" => "page",
        "property" | "userProperty" => {
            let map = if filter.field == "property" {
                "properties["
            } else {
                "userProperties["
            };
            statement
                .push_sql(map)
                .push_text_param(&filter.key, ParamOptions::plain())
                .push_sql("]");
            return Ok(());
        }
        _ => return Err("Unknown product analytics field.".to_string()),
    };
    statement.push_sql(column);
    Ok(())
}

/// `filtersCondition`: " AND <field> = <value>" for every filter, a page in any spelling.
fn push_filters(statement: &mut Statement, filters: &[SegmentFilter]) -> Result<(), String> {
    for filter in filters {
        statement.push_sql(" AND ");
        if filter.field == "page" {
            push_same_path(statement, "page", &filter.value);
            continue;
        }
        push_field_value(statement, filter)?;
        statement
            .push_sql(" = ")
            .push_text_param(&filter.value, ParamOptions::plain());
    }
    Ok(())
}

/// `stepCondition`: one event of a read, in a window, in a segment.
fn push_step_condition(
    statement: &mut Statement,
    event: &FunnelEvent,
    filters: &[SegmentFilter],
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<(), String> {
    statement.push_sql("(");
    push_event_condition(statement, event);
    push_time_window(statement, start, end);
    push_filters(statement, filters)?;
    statement.push_sql(")");
    Ok(())
}

/// When the later steps may still be done: the range's end, or up to the window after it, but
/// never after now.
fn later_end(read: &FunnelRead<'_>) -> DateTime<Utc> {
    let after = (read.end + ChronoDuration::milliseconds(read.window_ms)).min(read.now);
    read.end.max(after)
}

/// The statement of a funnel read (`getFunnel`): one row, `paPeople<i>` people reached step `i`,
/// `paMedian<i>` the median time from the step before.
pub fn funnel_statement(read: &FunnelRead<'_>) -> Result<Statement, String> {
    let step_count = read.steps.len();
    let later = later_end(read);
    let pad = ChronoDuration::milliseconds(SESSION_REPLAY_MAX_SESSION_MS);
    let (scan_start, scan_end) = (read.start - pad, later + pad);
    let step_end = |index: usize| if index == 0 { read.end } else { later };

    // Every session with an event some step matches (`foldSessions`).
    let mut matched = Statement::new();
    matched.push_sql("SELECT sessionId AS paSessionId, max(visitorId) AS paVisitorId");
    for (index, step) in read.steps.iter().enumerate() {
        matched.push_sql(", groupArrayIf(toUnixTimestamp64Milli(time), ");
        push_step_condition(
            &mut matched,
            step,
            read.filters,
            read.start,
            step_end(index),
        )?;
        matched.push_sql(&format!(") AS paS{index}"));
    }
    matched.push_sql(" FROM RumProductAnalyticsEventV1 WHERE ");
    push_scope(&mut matched, read);
    push_time_window(&mut matched, scan_start, scan_end);
    matched.push_sql(" AND (");
    for (index, step) in read.steps.iter().enumerate() {
        if index > 0 {
            matched.push_sql(" OR ");
        }
        push_step_condition(
            &mut matched,
            step,
            read.filters,
            read.start,
            step_end(index),
        )?;
    }
    matched.push_sql(") GROUP BY sessionId");

    // The user each session named (`sessionUsers`), as the projection proj_session_user keeps it.
    let mut users = Statement::new();
    users.push_sql("SELECT sessionId AS paUserSessionId, max(identifiedUserKey) AS paSessionUserKey FROM RumProductAnalyticsEventV1 WHERE ");
    push_scope(&mut users, read);
    users
        .push_sql(" AND toStartOfHour(time) >= toStartOfHour(")
        .push_param(ChParamType::DateTime64, clickhouse_time(scan_start))
        .push_sql(") AND toStartOfHour(time) <= toStartOfHour(")
        .push_param(ChParamType::DateTime64, clickhouse_time(scan_end))
        .push_sql(") GROUP BY sessionId HAVING paSessionUserKey != ''");

    let columns: Vec<String> = (0..step_count).map(|index| format!("paS{index}")).collect();

    // `withSessionUsers`, then `sessionsWithPeople`.
    let mut fold = Statement::new();
    fold.push_sql("SELECT paSessionId, ifNull(paSessionUserKey, '') AS paUserKey, paVisitorId");
    for column in &columns {
        fold.push_sql(&format!(", {column}"));
    }
    fold.push_sql(" FROM (")
        .append(&matched)
        .push_sql(") AS paSessionRows ANY LEFT JOIN (")
        .append(&users)
        .push_sql(") AS paSessionUserRows ON paSessionId = paUserSessionId");
    let mut people = Statement::new();
    people.push_sql(&format!(
        "SELECT paSessionId, {PERSON_KEY_SQL} AS paPersonKey"
    ));
    for column in &columns {
        people.push_sql(&format!(", {column}"));
    }
    people.push_sql(" FROM (").append(&fold).push_sql(")");

    // Per person: the first step's earliest times, and every later step's times.
    let mut per_person = Statement::new();
    per_person
        .push_sql("SELECT paPersonKey, arraySlice(arraySort(groupArrayArray(paS0)), 1, ")
        .push_param(
            ChParamType::UInt64,
            PRODUCT_ANALYTICS_FUNNEL_MAX_STARTS.to_string(),
        )
        .push_sql(") AS paStarts");
    for index in 1..step_count {
        per_person.push_sql(&format!(
            ", arraySort(groupArrayArray(paS{index})) AS paAll{index}"
        ));
    }
    per_person
        .push_sql(" FROM (")
        .append(&people)
        .push_sql(") WHERE paPersonKey != '' GROUP BY paPersonKey HAVING notEmpty(paStarts)");

    // Only the later times after the first start can be used: the first of those.
    let mut bounded = Statement::new();
    bounded.push_sql("SELECT paStarts");
    for index in 1..step_count {
        bounded
            .push_sql(&format!(
                ", arraySlice(arrayFilter(paX -> paX >= paStarts[1], paAll{index}), 1, "
            ))
            .push_param(
                ChParamType::UInt64,
                PRODUCT_ANALYTICS_FUNNEL_MAX_TIMES_PER_STEP.to_string(),
            )
            .push_sql(&format!(") AS paT{index}"));
    }
    bounded
        .push_sql(" FROM (")
        .append(&per_person)
        .push_sql(")");

    // The chains: paC<k>, for every start, the time of step k on the chain from it, 0 where the
    // chain stopped before it.
    let mut chains = Statement::new();
    chains.push_sql("SELECT paStarts");
    for index in 1..step_count {
        let comparison = if read.steps.get(index) == read.steps.get(index - 1) {
            ">"
        } else {
            ">="
        };
        if index == 1 {
            chains
                .push_sql(&format!(
                    ", arrayMap(paS -> arrayFirst(paX -> paX {comparison} paS AND paX <= paS + "
                ))
                .push_param(ChParamType::Int64, read.window_ms.to_string())
                .push_sql(", paT1), paStarts) AS paC1");
        } else {
            chains
                .push_sql(&format!(
                    ", arrayMap((paS, paP) -> if(paP = 0, 0, arrayFirst(paX -> paX {comparison} paP AND paX <= paS + "
                ))
                .push_param(ChParamType::Int64, read.window_ms.to_string())
                .push_sql(&format!(
                    ", paT{index})), paStarts, paC{}) AS paC{index}",
                    index - 1
                ));
        }
    }
    chains.push_sql(" FROM (").append(&bounded).push_sql(")");

    // Per person: how far their best chain got, and the times between its steps.
    let chain_arguments: Vec<String> = (1..step_count).map(|index| format!("paC{index}")).collect();
    let lambda_arguments: Vec<String> =
        (1..step_count).map(|index| format!("paV{index}")).collect();
    let chain_steps: Vec<String> = (1..step_count)
        .map(|index| format!("(paV{index} != 0)"))
        .collect();
    let lambda = if lambda_arguments.len() == 1 {
        lambda_arguments[0].clone()
    } else {
        format!("({})", lambda_arguments.join(", "))
    };
    let levels = format!(
        "arrayMap({lambda} -> toUInt8(1 + {}), {})",
        chain_steps.join(" + "),
        chain_arguments.join(", ")
    );
    let mut best = Statement::new();
    best.push_sql("SELECT paLevel");
    for index in 1..step_count {
        let previous = if index == 1 {
            "paStarts[paBest]".to_string()
        } else {
            format!("paC{}[paBest]", index - 1)
        };
        best.push_sql(&format!(", paC{index}[paBest] - {previous} AS paD{index}"));
    }
    best.push_sql(&format!(
        " FROM (SELECT *, arrayMax(paLevels) AS paLevel, indexOf(paLevels, paLevel) AS paBest FROM (SELECT *, {levels} AS paLevels FROM ("
    ))
    .append(&chains)
    .push_sql(")))");

    let mut columns: Vec<String> = Vec::new();
    for index in 0..step_count {
        columns.push(format!(
            "toFloat64(countIf(paLevel >= {})) AS paPeople{index}",
            index + 1
        ));
        if index > 0 {
            columns.push(format!(
                "toFloat64(ifNotFinite(quantileIf(0.5)(paD{index}, paLevel >= {}), 0)) AS paMedian{index}",
                index + 1
            ));
        }
    }
    let mut statement = Statement::new();
    statement
        .push_sql("SELECT ")
        .push_sql(&columns.join(", "))
        .push_sql(" FROM (")
        .append(&best)
        .push_sql(")");
    Ok(statement)
}

/// The people of each step, from the read's one row.
pub fn funnel_step_counts(steps: &[FunnelEvent], row: Option<&Value>) -> Vec<FunnelStepCount> {
    let empty = Value::Null;
    let row = row.unwrap_or(&empty);
    steps
        .iter()
        .enumerate()
        .map(|(index, step)| {
            let people = read_finite_number(row, &format!("paPeople{index}"));
            FunnelStepCount {
                kind: step.kind.clone(),
                name: step.name.clone(),
                people: if people > 0.0 { people as u64 } else { 0 },
            }
        })
        .collect()
}

/// Reads a funnel (`getFunnel`): the people of each of its steps.
pub async fn read_funnel(
    clickhouse: &ClickHouseClient,
    read: &FunnelRead<'_>,
) -> Result<Vec<FunnelStepCount>, String> {
    if read.steps.is_empty() {
        return Ok(Vec::new());
    }
    let statement = funnel_statement(read)?;
    let rows = clickhouse
        .query_statement_json_values(&statement, &interactive_read_settings())
        .await
        .map_err(|error| error.to_string())?;
    Ok(funnel_step_counts(read.steps, rows.first()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(kind: &str, name: &str) -> FunnelEvent {
        FunnelEvent {
            kind: kind.to_string(),
            name: name.to_string(),
        }
    }

    #[test]
    fn a_saved_funnel_is_read_as_the_funnels_page_keeps_it() {
        let definition = FunnelDefinition::read(&json!({
            "steps": [
                { "kind": "page", "name": "/cart" },
                { "kind": "custom", "name": "checkout_started" },
                { "kind": "session", "name": "ignored" },
            ],
            "filters": [{ "field": "country", "value": "DE" }],
            "extra": true,
        }));
        assert_eq!(
            definition,
            Some(FunnelDefinition {
                steps: vec![
                    event("page", "/cart"),
                    event("custom", "checkout_started"),
                    event("session", ""),
                ],
                window_ms: 86_400_000,
                filters: vec![SegmentFilter {
                    field: "country".to_string(),
                    key: String::new(),
                    value: "DE".to_string(),
                }],
            })
        );
        // One step, an unknown window, no steps at all: none.
        assert_eq!(
            FunnelDefinition::read(&json!({ "steps": [{ "kind": "page", "name": "/cart" }] })),
            None
        );
        assert_eq!(
            FunnelDefinition::read(&json!({
                "steps": [{ "kind": "page", "name": "/a" }, { "kind": "page", "name": "/b" }],
                "windowMs": 5,
            })),
            None
        );
        assert_eq!(FunnelDefinition::read(&json!("funnel")), None);
    }

    #[test]
    fn a_page_is_matched_in_any_of_its_spellings() {
        assert!(!has_path_spellings("/cart"));
        assert!(has_path_spellings("/caf%C3%A9"));
        assert!(has_path_spellings("/café"));
        let mut plain = Statement::new();
        push_same_path(&mut plain, "name", "/cart");
        assert_eq!(plain.sql, "(name = {p0:String})");
        let mut spelled = Statement::new();
        push_same_path(&mut spelled, "name", "/caf%C3%A9");
        assert_eq!(
            spelled.sql,
            "(name = {p0:String} OR ((position(name, '%') > 0 OR length(name) != lengthUTF8(name)) AND normalizeUTF8NFC(toValidUTF8(decodeURLComponent(replaceRegexpAll(name, '%([0-7][0-9A-Fa-f])', '%EF%BF%BF%\\\\1')))) = normalizeUTF8NFC(toValidUTF8(decodeURLComponent(replaceRegexpAll({p1:String}, '%([0-7][0-9A-Fa-f])', '%EF%BF%BF%\\\\1'))))))"
        );
    }

    #[test]
    fn the_read_is_of_one_application_and_binds_every_value() -> Result<(), String> {
        let now = DateTime::from_timestamp(1_795_000_000, 0).unwrap_or_default();
        let steps = [
            event("page", "/cart"),
            event("page", "/cart"),
            event("custom", "paid"),
        ];
        let filters = [SegmentFilter {
            field: "property".to_string(),
            key: "plan".to_string(),
            value: "gold-tier".to_string(),
        }];
        let read = FunnelRead {
            project_id: Uuid::from_u128(1),
            rum_application_id: Uuid::from_u128(2),
            start: now - ChronoDuration::hours(7),
            end: now - ChronoDuration::hours(1),
            steps: &steps,
            filters: &filters,
            window_ms: 3_600_000,
            now,
        };
        let statement = funnel_statement(&read)?;
        let sql = &statement.sql;
        // The same event twice: the second strictly after the first.
        assert!(
            sql.contains("arrayMap(paS -> arrayFirst(paX -> paX > paS AND paX <= paS + "),
            "{sql}"
        );
        assert!(
            sql.contains("arrayMap((paS, paP) -> if(paP = 0, 0, arrayFirst(paX -> paX >= paP AND paX <= paS + "),
            "{sql}"
        );
        assert!(sql.contains("properties[{p"), "{sql}");
        assert!(
            sql.contains(
                "arrayMap((paV1, paV2) -> toUInt8(1 + (paV1 != 0) + (paV2 != 0)), paC1, paC2)"
            ),
            "{sql}"
        );
        assert!(sql.starts_with("SELECT toFloat64(countIf(paLevel >= 1)) AS paPeople0, toFloat64(countIf(paLevel >= 2)) AS paPeople1, toFloat64(ifNotFinite(quantileIf(0.5)(paD1, paLevel >= 2), 0)) AS paMedian1"), "{sql}");
        for value in ["/cart", "paid", "plan", "gold-tier"] {
            assert!(!sql.contains(value), "{value} {sql}");
            assert!(
                statement.params.values().any(|bound| bound == value),
                "{value}"
            );
        }
        // The later steps until the window after the range's end.
        assert_eq!(later_end(&read), now);
        let early = FunnelRead {
            end: now - ChronoDuration::hours(3),
            ..read
        };
        assert_eq!(later_end(&early), now - ChronoDuration::hours(2));
        assert_eq!(
            funnel_step_counts(
                &steps,
                Some(&json!({ "paPeople0": 40.0, "paPeople1": 12.0 }))
            ),
            [
                FunnelStepCount {
                    kind: "page".to_string(),
                    name: "/cart".to_string(),
                    people: 40
                },
                FunnelStepCount {
                    kind: "page".to_string(),
                    name: "/cart".to_string(),
                    people: 12
                },
                FunnelStepCount {
                    kind: "custom".to_string(),
                    name: "paid".to_string(),
                    people: 0
                },
            ]
        );
        Ok(())
    }
}
