//! What an erasure deletes of product analytics (Node's
//! `RumProductAnalyticsErasure`): the session summaries and events of the
//! sessions a batch erases, by id, and - once a request has found every
//! recording it will - what only product analytics still holds of its
//! subject: a user's monthly rows and the events naming them, an
//! application's rows, a date range's summaries and events. Summaries are
//! kept for 13 months, longer than most recordings, so a subject the session
//! headers no longer name can still be there.
//!
//! Each filter is counted, then deleted: how many rows went is what the
//! request shows (`productAnalyticsRowsDeleted`). The deletes of one request
//! never match the same rows twice, so a row counts once.

use chrono::{DateTime, Utc};
use ou_db_ch::{format_clickhouse_datetime64, to_array_text, ChParamType, Statement};
use uuid::Uuid;

/// Session ids per delete (`PRODUCT_ANALYTICS_ERASURE_IDS_PER_MUTATION`).
pub const PRODUCT_ANALYTICS_ERASURE_IDS_PER_MUTATION: usize = 1000;

/// The prefix of a signed-in person's key in the monthly rows
/// (`PRODUCT_ANALYTICS_IDENTIFIED_PREFIX`).
pub const PRODUCT_ANALYTICS_IDENTIFIED_PREFIX: &str = "u:";

/// The session summaries (`RumProductAnalyticsSession`).
pub const SESSION_TABLE: &str = "RumProductAnalyticsSessionV1";
/// The events (`RumProductAnalyticsEvent`).
pub const EVENT_TABLE: &str = "RumProductAnalyticsEventV1";
/// The monthly rows of each person (`RumProductAnalyticsUser`).
pub const USER_TABLE: &str = "RumProductAnalyticsUserV1";

/// The tables a session's rows are found in by its id
/// (`PRODUCT_ANALYTICS_SESSION_ID_TABLES`).
const SESSION_ID_TABLES: [&str; 2] = [SESSION_TABLE, EVENT_TABLE];

/// A request's type (`RumSessionErasureRequestType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErasureRequestType {
    /// A list of session ids, comma-separated.
    BySessionId,
    /// A person's key, as the session list shows it.
    ByIdentifiedUserKey,
    /// Every session that started between two dates.
    ByDateRange,
    /// Every session of an application.
    ByRumApplication,
}

impl ErasureRequestType {
    /// The type a request stores, or none.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "BySessionId" => Some(Self::BySessionId),
            "ByIdentifiedUserKey" => Some(Self::ByIdentifiedUserKey),
            "ByDateRange" => Some(Self::ByDateRange),
            "ByRumApplication" => Some(Self::ByRumApplication),
            _ => None,
        }
    }
}

/// One delete: the table, and the rows of it (`ProductAnalyticsErasureFilter`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductAnalyticsFilter {
    /// The distributed table, as reads name it.
    pub table: &'static str,
    /// The WHERE clause, its values parameters.
    pub filter: Statement,
}

/// `projectId = <project>`, and `AND rumApplicationId = <application>` when
/// the request is scoped to one.
fn scoped_to(project_id: Uuid, rum_application_id: Option<Uuid>) -> Statement {
    let mut statement = Statement::from_sql("projectId = ");
    statement.push_param(ChParamType::String, project_id.to_string());
    if let Some(application) = rum_application_id {
        application_clause(&mut statement, &application.to_string());
    }
    statement
}

fn application_clause(statement: &mut Statement, rum_application_id: &str) {
    statement.push_sql(" AND rumApplicationId = ");
    statement.push_param(ChParamType::String, rum_application_id.to_string());
}

/// ` = <key>` for one key, ` IN <keys>` for more (`matchUserKeys`).
pub fn push_match_user_keys(statement: &mut Statement, keys: &[String]) {
    match keys {
        [one] => {
            statement.push_sql(" = ");
            statement.push_param(ChParamType::String, one.clone());
        }
        _ => {
            statement.push_sql(" IN ");
            statement.push_param(ChParamType::ArrayString, to_array_text(keys));
        }
    }
}

fn push_time_between(
    statement: &mut Statement,
    column: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) {
    statement.push_sql(&format!(" AND {column} >= "));
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(start));
    statement.push_sql(&format!(" AND {column} <= "));
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(end));
}

/// The request's own key first, then the others it found, each once
/// (`userKeysOf`).
pub fn user_keys_of(request_key: &str, other_user_keys: &[String]) -> Result<Vec<String>, String> {
    let own = request_key.trim();
    if own.is_empty() {
        return Err("ByIdentifiedUserKey erasure request has no user key".to_string());
    }
    let mut keys = vec![own.to_string()];
    for key in other_user_keys.iter().map(|key| key.trim()) {
        if !key.is_empty() && !keys.iter().any(|kept| kept == key) {
            keys.push(key.to_string());
        }
    }
    Ok(keys)
}

/// Every session's summaries and events, by id, a thousand ids to a delete
/// (`buildProductAnalyticsSessionIdFilters`), with `extra` after each.
pub fn session_id_filters(
    project_id: Uuid,
    rum_application_id: Option<Uuid>,
    session_ids: &[String],
    tables: &[&'static str],
    extra: Option<&dyn Fn(&mut Statement)>,
) -> Vec<ProductAnalyticsFilter> {
    let mut distinct: Vec<String> = Vec::new();
    for id in session_ids {
        if !id.is_empty() && !distinct.contains(id) {
            distinct.push(id.clone());
        }
    }
    let mut filters = Vec::new();
    for ids in distinct.chunks(PRODUCT_ANALYTICS_ERASURE_IDS_PER_MUTATION) {
        for table in tables {
            let mut filter = scoped_to(project_id, rum_application_id);
            filter.push_sql(" AND sessionId IN ");
            filter.push_param(ChParamType::ArrayString, to_array_text(ids));
            if let Some(extra) = extra {
                extra(&mut filter);
            }
            filters.push(ProductAnalyticsFilter { table, filter });
        }
    }
    filters
}

/// What a batch of erased sessions takes of product analytics
/// (`buildProductAnalyticsBatchFilters`): an application's batches leave
/// its rows to the application-wide deletes; a date range's leave the
/// summaries, and the events inside the range, to its range deletes.
pub fn batch_filters(
    project_id: Uuid,
    request_type: ErasureRequestType,
    session_ids: &[String],
    start_date: Option<DateTime<Utc>>,
    end_date: Option<DateTime<Utc>>,
) -> Result<Vec<ProductAnalyticsFilter>, String> {
    match request_type {
        ErasureRequestType::ByRumApplication => Ok(Vec::new()),
        ErasureRequestType::ByDateRange => {
            let (Some(start), Some(end)) = (start_date, end_date) else {
                return Err("ByDateRange erasure request has no start or end date".to_string());
            };
            let outside = move |statement: &mut Statement| {
                statement.push_sql(" AND (time < ");
                statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(start));
                statement.push_sql(" OR time > ");
                statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(end));
                statement.push_sql(")");
            };
            Ok(session_id_filters(
                project_id,
                None,
                session_ids,
                &[EVENT_TABLE],
                Some(&outside),
            ))
        }
        _ => Ok(session_id_filters(
            project_id,
            None,
            session_ids,
            &SESSION_ID_TABLES,
            None,
        )),
    }
}

/// Inputs describing the subject of a product analytics erasure pass.
#[derive(Debug, Clone, Copy)]
pub struct SubjectFiltersInput<'a> {
    /// Owning project.
    pub project_id: Uuid,
    /// Kind of erasure request.
    pub request_type: ErasureRequestType,
    /// Optional RUM application scope.
    pub rum_application_id: Option<Uuid>,
    /// Primary target identifier (`sessionId`, `identifiedUserKey`, or `rumApplicationId`).
    pub target_value: &'a str,
    /// Additional user keys discovered for the subject across passes.
    pub other_user_keys: &'a [String],
    /// Optional lower date bound for application-level erasure.
    pub start_date: Option<DateTime<Utc>>,
    /// Optional upper date bound for application-level erasure.
    pub end_date: Option<DateTime<Utc>>,
    /// Session IDs discovered for this pass.
    pub session_ids: &'a [String],
    /// Whether this pass is the final pass (allowing user-key event/month deletes).
    pub is_final_pass: bool,
}

/// What a request's subject leaves in product analytics once its
/// recordings are erased (`buildProductAnalyticsErasureFilters`).
pub fn subject_filters(
    input: &SubjectFiltersInput<'_>,
) -> Result<Vec<ProductAnalyticsFilter>, String> {
    let SubjectFiltersInput {
        project_id,
        request_type,
        rum_application_id,
        target_value,
        other_user_keys,
        start_date,
        end_date,
        session_ids,
        is_final_pass,
    } = *input;
    let by_session_ids = || {
        session_id_filters(
            project_id,
            rum_application_id,
            session_ids,
            &SESSION_ID_TABLES,
            None,
        )
    };
    match request_type {
        ErasureRequestType::BySessionId => Ok(by_session_ids()),
        ErasureRequestType::ByIdentifiedUserKey => {
            let user_keys = user_keys_of(target_value, other_user_keys)?;
            if !is_final_pass {
                return Ok(by_session_ids());
            }
            let mut months = scoped_to(project_id, rum_application_id);
            months.push_sql(" AND personKey");
            let person_keys: Vec<String> = user_keys
                .iter()
                .map(|key| format!("{PRODUCT_ANALYTICS_IDENTIFIED_PREFIX}{key}"))
                .collect();
            push_match_user_keys(&mut months, &person_keys);
            let mut events = scoped_to(project_id, rum_application_id);
            events.push_sql(" AND identifiedUserKey");
            push_match_user_keys(&mut events, &user_keys);
            let mut filters = by_session_ids();
            filters.push(ProductAnalyticsFilter {
                table: USER_TABLE,
                filter: months,
            });
            filters.push(ProductAnalyticsFilter {
                table: EVENT_TABLE,
                filter: events,
            });
            Ok(filters)
        }
        ErasureRequestType::ByRumApplication => {
            let application = Some(target_value.trim())
                .filter(|value| !value.is_empty())
                .map(str::to_string)
                .or_else(|| rum_application_id.map(|id| id.to_string()))
                .ok_or_else(|| {
                    "ByRumApplication erasure request carries no application id".to_string()
                })?;
            Ok([SESSION_TABLE, USER_TABLE, EVENT_TABLE]
                .into_iter()
                .map(|table| {
                    let mut filter = Statement::from_sql("projectId = ");
                    filter.push_param(ChParamType::String, project_id.to_string());
                    application_clause(&mut filter, &application);
                    ProductAnalyticsFilter { table, filter }
                })
                .collect())
        }
        ErasureRequestType::ByDateRange => {
            let (Some(start), Some(end)) = (start_date, end_date) else {
                return Err("ByDateRange erasure request has no start or end date".to_string());
            };
            let mut sessions = scoped_to(project_id, rum_application_id);
            push_time_between(&mut sessions, "startTime", start, end);
            let mut events = scoped_to(project_id, rum_application_id);
            push_time_between(&mut events, "time", start, end);
            Ok(vec![
                ProductAnalyticsFilter {
                    table: SESSION_TABLE,
                    filter: sessions,
                },
                ProductAnalyticsFilter {
                    table: EVENT_TABLE,
                    filter: events,
                },
            ])
        }
    }
}

/// A user's sessions in the summaries, or in the events, at most `limit`
/// of them (`buildProductAnalyticsUserSessionLookup`).
pub fn user_session_lookup(
    database: &str,
    project_id: Uuid,
    identified_user_key: &str,
    other_user_keys: &[String],
    rum_application_id: Option<Uuid>,
    limit: usize,
    table: &'static str,
) -> Result<Statement, String> {
    let user_keys = user_keys_of(identified_user_key, other_user_keys)?;
    let mut statement = Statement::from_sql("SELECT DISTINCT sessionId AS paSessionId FROM ");
    statement.push_identifier(database);
    statement.push_sql(".");
    statement.push_identifier(table);
    statement.push_sql(" WHERE ");
    statement.append(&scoped_to(project_id, rum_application_id));
    statement.push_sql(" AND identifiedUserKey");
    push_match_user_keys(&mut statement, &user_keys);
    statement.push_sql(&format!(" LIMIT {limit}"));
    Ok(statement)
}

/// What a filter's delete is about to remove (`buildProductAnalyticsCountStatement`):
/// a session summary once, a person's month once, an event each.
pub fn count_statement(database: &str, filter: &ProductAnalyticsFilter) -> Statement {
    let counted = match filter.table {
        SESSION_TABLE => "uniqExact(sessionId)",
        USER_TABLE => "uniqExact(personKey, month)",
        _ => "count()",
    };
    let mut statement = Statement::from_sql(format!("SELECT toFloat64({counted}) AS paRows FROM "));
    statement.push_identifier(database);
    statement.push_sql(".");
    statement.push_identifier(filter.table);
    statement.push_sql(" WHERE ");
    statement.append(&filter.filter);
    statement
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("s{i}")).collect()
    }

    #[test]
    fn requests_are_read_by_nodes_four_types() {
        assert_eq!(
            ErasureRequestType::parse("BySessionId"),
            Some(ErasureRequestType::BySessionId)
        );
        assert_eq!(
            ErasureRequestType::parse("ByIdentifiedUserKey"),
            Some(ErasureRequestType::ByIdentifiedUserKey)
        );
        assert_eq!(
            ErasureRequestType::parse("ByDateRange"),
            Some(ErasureRequestType::ByDateRange)
        );
        assert_eq!(
            ErasureRequestType::parse("ByRumApplication"),
            Some(ErasureRequestType::ByRumApplication)
        );
        assert_eq!(ErasureRequestType::parse("VisitorId"), None);
    }

    #[test]
    fn batches_take_their_sessions_by_id_but_where_a_wider_delete_will() {
        let project = Uuid::nil();
        let by_id = batch_filters(
            project,
            ErasureRequestType::BySessionId,
            &ids(1001),
            None,
            None,
        )
        .unwrap_or_default();
        // Two chunks of ids, each for the summaries and the events.
        assert_eq!(by_id.len(), 4);
        assert_eq!(by_id[0].table, SESSION_TABLE);
        assert_eq!(by_id[1].table, EVENT_TABLE);
        assert!(batch_filters(
            project,
            ErasureRequestType::ByRumApplication,
            &ids(3),
            None,
            None
        )
        .unwrap_or_default()
        .is_empty());
        let range = batch_filters(
            project,
            ErasureRequestType::ByDateRange,
            &ids(3),
            Some(Utc::now()),
            Some(Utc::now()),
        )
        .unwrap_or_default();
        assert_eq!(range.len(), 1);
        assert!(
            range[0].filter.sql.contains("(time < "),
            "{}",
            range[0].filter.sql
        );
        assert!(batch_filters(
            project,
            ErasureRequestType::ByDateRange,
            &ids(3),
            None,
            None
        )
        .is_err());
    }

    #[test]
    fn a_users_last_pass_takes_their_months_and_events_by_every_key() -> Result<(), String> {
        let user_ids = ids(2);
        let extra_keys = ["k2".to_string(), "k1".to_string()];
        let filters = subject_filters(&SubjectFiltersInput {
            project_id: Uuid::nil(),
            request_type: ErasureRequestType::ByIdentifiedUserKey,
            rum_application_id: None,
            target_value: " k1 ",
            other_user_keys: &extra_keys,
            start_date: None,
            end_date: None,
            session_ids: &user_ids,
            is_final_pass: true,
        })?;
        assert_eq!(filters.len(), 4);
        assert_eq!(filters[2].table, USER_TABLE);
        assert!(filters[2]
            .filter
            .params
            .values()
            .any(|value| value.contains("u:k2")));
        assert_eq!(filters[3].table, EVENT_TABLE);
        let not_last = subject_filters(&SubjectFiltersInput {
            project_id: Uuid::nil(),
            request_type: ErasureRequestType::ByIdentifiedUserKey,
            rum_application_id: None,
            target_value: "k1",
            other_user_keys: &[],
            start_date: None,
            end_date: None,
            session_ids: &user_ids,
            is_final_pass: false,
        })?;
        assert_eq!(not_last.len(), 2);
        assert!(user_keys_of("  ", &[]).is_err());
        let app = subject_filters(&SubjectFiltersInput {
            project_id: Uuid::nil(),
            request_type: ErasureRequestType::ByRumApplication,
            rum_application_id: None,
            target_value: "",
            other_user_keys: &[],
            start_date: None,
            end_date: None,
            session_ids: &[],
            is_final_pass: true,
        });
        assert!(app.is_err());
        Ok(())
    }

    #[test]
    fn a_count_counts_what_its_delete_removes() {
        let filter = ProductAnalyticsFilter {
            table: USER_TABLE,
            filter: Statement::from_sql("1"),
        };
        assert!(count_statement("db", &filter)
            .sql
            .starts_with("SELECT toFloat64(uniqExact(personKey, month)) AS paRows FROM "));
    }
}
