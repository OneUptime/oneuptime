//! The lines around a log: the few written right before it and the few right after it, of the same
//! service, host or other resource. The panel of a log shows them, and the page of an exception
//! that has no trace.

use super::*;
use ou_db_ch::{ClickHouseClient, SettingValue};

/// How far from the log its neighbours are looked for, in minutes. A wider step is read only for
/// the lines that are still missing, and only where no step before it has read.
const STEPS_MINUTES: [i64; 3] = [15, 120, 1440];

const LINES_BY_DEFAULT: u64 = 5;
const MOST_LINES: u64 = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Before,
    After,
}

/// What the lines are looked for around.
struct Moment {
    time: DateTime<Utc>,
    /// The log's own ID when its row was found. Lines of the very same time are told apart by
    /// theirs, which are handed out in the order lines come in and are the order of the list.
    log_id: Option<String>,
}

struct ContextQuestion<'a> {
    client: &'a ClickHouseClient,
    req: &'a ScopedSignalRequest,
    entity_id: Option<String>,
    log_id: Option<String>,
    session_ids: Vec<String>,
    count: usize,
}

pub(super) async fn logs_context(
    State(st): State<Arc<AnalyticsApiState>>,
    h: RequestCaller,
    Json(b): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let req = prepare_signal_request(&st, &h, b, SIG_LOG).await?;
    let text = |name: &str| {
        req.body
            .get(name)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    };
    let time = req
        .body
        .get("time")
        .ok_or_else(|| AnalyticsApiError::BadData("time is required for log context".into()))
        .and_then(|v| parse_datetime_value(v).map_err(AnalyticsApiError::from))?;
    let count = req
        .body
        .get("count")
        .or_else(|| req.body.get("limit"))
        .and_then(Value::as_u64)
        .unwrap_or(LINES_BY_DEFAULT)
        .clamp(1, MOST_LINES) as usize;
    let question = ContextQuestion {
        client: &st.client,
        req: &req,
        entity_id: text("primaryEntityId").or_else(|| text("serviceId")),
        log_id: text("logId"),
        session_ids: extract_opt_string_vec(&req.body, "sessionIds").unwrap_or_default(),
        count,
    };

    // The lines of a resource whose logs the caller may not read are those of one without logs.
    if let Some(id) = &question.entity_id {
        if !req.service_filter.allows(id) {
            return Ok((StatusCode::OK, Json(json!({ "before": [], "after": [] }))).into_response());
        }
    }

    let moment = question.moment(time).await?;
    let (mut before, after) = tokio::try_join!(
        question.lines(Side::Before, &moment),
        question.lines(Side::After, &moment),
    )?;
    before.reverse();
    Ok((
        StatusCode::OK,
        Json(json!({ "before": before, "after": after })),
    )
        .into_response())
}

/// `time`, `minutes` later; `time` itself at the end of the calendar.
fn moved(time: DateTime<Utc>, minutes: i64) -> DateTime<Utc> {
    time.checked_add_signed(ChronoDuration::minutes(minutes))
        .unwrap_or(time)
}

fn push_moment(stmt: &mut Statement, condition: &str, time: DateTime<Utc>) {
    stmt.push_sql(condition);
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(time));
}

impl ContextQuestion<'_> {
    /// `SELECT {columns}` of the lines the question is about, whenever they were written.
    fn select(&self, columns: &str) -> Statement {
        let mut stmt = Statement::from_sql(format!("SELECT {columns} FROM "));
        stmt.push_identifier(self.client.database());
        stmt.push_sql(".LogItemV3 WHERE projectId = ");
        stmt.push_param(ChParamType::String, self.req.project_id.clone());
        match &self.entity_id {
            Some(id) => {
                stmt.push_sql(" AND primaryEntityId = ");
                stmt.push_param(ChParamType::String, id.clone());
            }
            None => self
                .req
                .service_filter
                .append_to_statement(&mut stmt, "primaryEntityId"),
        }
        stmt.push_sql(" AND retentionDate >= now()");
        stmt
    }

    /// The exact time of the log. A browser knows it to the millisecond, in which a busy service
    /// writes several lines. An exception has no log, and is asked about by its own time.
    async fn moment(&self, asked: DateTime<Utc>) -> Result<Moment, AnalyticsApiError> {
        let without_log = Moment {
            time: asked,
            log_id: None,
        };
        let (Some(log_id), Some(end)) = (
            &self.log_id,
            asked.checked_add_signed(ChronoDuration::milliseconds(1)),
        ) else {
            return Ok(without_log);
        };
        let mut stmt = self.select("time");
        push_moment(&mut stmt, " AND time >= ", asked);
        push_moment(&mut stmt, " AND time < ", end);
        stmt.push_sql(" AND _id = ");
        stmt.push_text_param(log_id, ParamOptions::plain());
        stmt.push_sql(" LIMIT 1");
        let found = self.read(&stmt).await?;
        let Some(stored) = found.first().and_then(|row| row.get("time")) else {
            return Ok(without_log);
        };
        Ok(Moment {
            time: parse_datetime_value(stored)?,
            log_id: Some(log_id.clone()),
        })
    }

    /// Up to `count` lines of one side, the nearest to the moment first.
    async fn lines(&self, side: Side, moment: &Moment) -> Result<Vec<Value>, AnalyticsApiError> {
        let mut found: Vec<Value> = Vec::new();
        let mut read_to = None;
        for minutes in STEPS_MINUTES {
            let missing = self.count.saturating_sub(found.len());
            if missing == 0 {
                break;
            }
            let end = match side {
                Side::Before => moved(moment.time, -minutes),
                Side::After => moved(moment.time, minutes),
            };
            let stmt = self.step(side, moment, read_to, end, missing);
            found.extend(self.read(&stmt).await?);
            read_to = Some(end);
        }
        Ok(found)
    }

    /// One step of a side: from the moment, or from where the step before it ended, to `end`.
    fn step(
        &self,
        side: Side,
        moment: &Moment,
        read_to: Option<DateTime<Utc>>,
        end: DateTime<Utc>,
        limit: usize,
    ) -> Statement {
        let mut stmt = self.select(
            "_id, time, timeUnixNano, primaryEntityId, severityText, severityNumber, body, \
             traceId, spanId, attributes",
        );
        let (nearer, further, order) = match side {
            Side::Before => ("<", ">=", "DESC"),
            Side::After => (">", "<=", "ASC"),
        };
        push_moment(&mut stmt, &format!(" AND time {further} "), end);
        match (read_to, &moment.log_id) {
            (Some(read_to), _) => {
                push_moment(&mut stmt, &format!(" AND time {nearer} "), read_to);
            }
            (None, Some(log_id)) => {
                push_moment(&mut stmt, &format!(" AND time {nearer}= "), moment.time);
                push_moment(&mut stmt, " AND (time != ", moment.time);
                stmt.push_sql(&format!(" OR _id {nearer} "));
                stmt.push_text_param(log_id, ParamOptions::plain());
                stmt.push_sql(")");
            }
            // A line of the very moment is shown once, as one that led to it.
            (None, None) if side == Side::Before => {
                push_moment(&mut stmt, " AND time <= ", moment.time);
            }
            (None, None) => push_moment(&mut stmt, " AND time > ", moment.time),
        }
        if let Some(log_id) = &self.log_id {
            stmt.push_sql(" AND _id != ");
            stmt.push_text_param(log_id, ParamOptions::plain());
        }
        if !self.session_ids.is_empty() {
            stmt.push_sql(" AND sessionId IN ");
            stmt.push_text_array_param(&self.session_ids, ParamOptions::plain());
        }
        stmt.push_sql(&format!(
            " ORDER BY time {order}, _id {order} LIMIT {limit}"
        ));
        stmt
    }

    /// Reads in the order of the table, so that ClickHouse stops at the last line it needs. For
    /// that reason the most rows a page may read are no limit here: ClickHouse holds it against
    /// every row of the window, however few are read.
    async fn read(&self, stmt: &Statement) -> Result<Vec<Value>, AnalyticsApiError> {
        let settings = QuerySettings {
            stops_at_limit: true,
            ..QuerySettings::interactive()
                .with_tier(QueryGuardrailTier::Interactive)
                .with_bound_scan_memory(true)
        }
        .with_additional("optimize_read_in_order", SettingValue::Int(1));
        Ok(self
            .client
            .query_statement_json_values(stmt, &settings)
            .await?)
    }
}
