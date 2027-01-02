//! Logs and spans counted by the minute. Beside its rows a table keeps how many of them each
//! minute has, by service and severity for the logs and by service, status and type for the spans
//! (the projections of `baseline/schema.sql` in `ou-db-ch`). Those sums are few however many rows
//! there are, so the bars above a list and the counts beside it come for a month as for an hour.

use super::*;

/// What the counted rows call their minute.
const MINUTE: &str = "minute";
/// What they call the number of rows that each of them stands for.
pub(super) const COUNTED: &str = "counted";

const SECONDS_PER_MINUTE: i64 = 60;
/// The fewest whole minutes that are read from the sums. The rows of a shorter range are few.
const MIN_WHOLE_MINUTES: i64 = 30;

/// The sums of a table.
pub(super) struct MinuteSums {
    /// The minute as the projection writes it: ClickHouse finds it by the same words alone.
    minute: &'static str,
    /// The columns that the rows are counted by.
    pub(super) columns: &'static [&'static str],
    /// The filters of a request that are about these columns.
    filters: &'static [&'static str],
}

/// `proj_severity_histogram_v2` of `LogItemV3`.
const SUMS_OF_LOGS: MinuteSums = MinuteSums {
    minute: "toStartOfInterval(time, toIntervalMinute(1))",
    columns: &["primaryEntityId", "severityText"],
    filters: &["severityTexts", "excludedSeverityTexts"],
};

/// `proj_hist_by_minute_v2` of `SpanItemV3`.
const SUMS_OF_SPANS: MinuteSums = MinuteSums {
    minute: "toStartOfMinute(startTime)",
    columns: &[
        "primaryEntityId",
        "statusCode",
        "isRootSpan",
        "isEntrySpan",
        "hasException",
    ],
    filters: &[
        "statusCodes",
        "spanStatuses",
        "excludedStatusCodes",
        "hasException",
        "rootOnly",
        "entryOnly",
    ],
};

impl MinuteSums {
    pub(super) fn of(sig: SignalSpec) -> Option<&'static Self> {
        match sig.table {
            "LogItemV3" => Some(&SUMS_OF_LOGS),
            "SpanItemV3" => Some(&SUMS_OF_SPANS),
            _ => None,
        }
    }
}

/// The minutes that a request's time range holds from their first second to their last.
struct WholeMinutes {
    from: DateTime<Utc>,
    /// The first minute that is not whole.
    to: DateTime<Utc>,
}

impl WholeMinutes {
    fn between(start: DateTime<Utc>, end: DateTime<Utc>) -> Option<Self> {
        let begun = start.timestamp() + SECONDS_PER_MINUTE - 1;
        let first = begun.div_euclid(SECONDS_PER_MINUTE);
        let last = end.timestamp().div_euclid(SECONDS_PER_MINUTE);
        if last - first < MIN_WHOLE_MINUTES {
            return None;
        }
        Some(Self {
            from: DateTime::from_timestamp(first * SECONDS_PER_MINUTE, 0)?,
            to: DateTime::from_timestamp(last * SECONDS_PER_MINUTE, 0)?,
        })
    }
}

/// The rows of a request that `filters` leave, counted by `columns`.
pub(super) struct CountedRows<'a> {
    pub(super) database: &'a str,
    pub(super) sig: SignalSpec,
    pub(super) req: &'a ScopedSignalRequest,
    pub(super) filters: &'a Map<String, Value>,
    /// Of a signal that has sums, columns that these know.
    pub(super) columns: &'a [&'a str],
    /// By [`MINUTE`] too.
    pub(super) by_minute: bool,
}

impl CountedRows<'_> {
    /// Appends them as a table of `columns` and [`COUNTED`]. The whole minutes of the range come
    /// from the sums, if those know each filter, and the seconds before and after them from the
    /// rows: the numbers are the ones a count of every row has.
    ///
    /// The sums do not know when a row's retention ended. Such a row counts until ClickHouse drops
    /// it in the night after, as it does in the total above the list.
    pub(super) fn push_to(&self, stmt: &mut Statement) -> Result<(), AnalyticsApiError> {
        let sums = MinuteSums::of(self.sig);
        let whole = WholeMinutes::between(self.req.start, self.req.end);
        stmt.push_sql("(");
        match sums.zip(whole) {
            Some((sums, whole)) if self.are_known_to(sums)? => {
                self.push_select(stmt);
                self.push_project(stmt);
                stmt.push_sql(&format!(" AND {} >= ", sums.minute));
                push_time(stmt, whole.from);
                stmt.push_sql(&format!(" AND {} < ", sums.minute));
                push_time(stmt, whole.to);
                self.push_known_filters(stmt)?;
                self.push_group_by(stmt);

                let at = self.sig.ts_col;
                stmt.push_sql(" UNION ALL ");
                self.push_select(stmt);
                self.push_project(stmt);
                stmt.push_sql(&format!(" AND ({at} >= "));
                push_time(stmt, self.req.start);
                stmt.push_sql(&format!(" AND {at} < "));
                push_time(stmt, whole.from);
                stmt.push_sql(&format!(" OR {at} >= "));
                push_time(stmt, whole.to);
                stmt.push_sql(&format!(" AND {at} <= "));
                push_time(stmt, self.req.end);
                stmt.push_sql(") AND retentionDate >= now()");
                self.push_known_filters(stmt)?;
                self.push_group_by(stmt);
            }
            _ => {
                self.push_select(stmt);
                append_common_where(stmt, self.sig, self.req, |filters| {
                    append_originals_only(&mut filters.values, self.sig);
                    self.push_signal_filters(filters, self.filters)
                })?;
                self.push_group_by(stmt);
            }
        }
        stmt.push_sql(")");
        Ok(())
    }

    /// Whether the sums tell the rows apart by every filter that is set. What the others add to a
    /// statement tells it, so that a filter which is new is never left out.
    fn are_known_to(&self, sums: &MinuteSums) -> Result<bool, AnalyticsApiError> {
        let mut of_each_row = Filters::default();
        append_row_filters(&mut of_each_row, self.sig, self.req)?;
        let known: Map<String, Value> = self
            .filters
            .iter()
            .filter(|(name, _)| sums.filters.contains(&name.as_str()))
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        let (mut all, mut of_the_sums) = (Filters::default(), Filters::default());
        self.push_signal_filters(&mut all, self.filters)?;
        self.push_signal_filters(&mut of_the_sums, &known)?;
        Ok(of_each_row.is_empty() && all == of_the_sums)
    }

    /// The minute in the words of the sums, when the rows are counted by it too.
    fn minute(&self) -> Option<&'static str> {
        MinuteSums::of(self.sig)
            .filter(|_| self.by_minute)
            .map(|sums| sums.minute)
    }

    fn push_select(&self, stmt: &mut Statement) {
        stmt.push_sql("SELECT ");
        if let Some(minute) = self.minute() {
            stmt.push_sql(&format!("{minute} AS {MINUTE}, "));
        }
        stmt.push_sql(&format!(
            "{}, count() AS {COUNTED} FROM ",
            self.columns.join(", ")
        ));
        stmt.push_identifier(self.database);
        stmt.push_sql(".");
        stmt.push_identifier(self.sig.table);
    }

    fn push_project(&self, stmt: &mut Statement) {
        stmt.push_sql(" WHERE projectId = ");
        stmt.push_param(ChParamType::String, self.req.project_id.clone());
    }

    fn push_known_filters(&self, stmt: &mut Statement) -> Result<(), AnalyticsApiError> {
        self.req
            .service_filter
            .append_to_statement(stmt, self.sig.resource_col);
        let mut filters = Filters::default();
        self.push_signal_filters(&mut filters, self.filters)?;
        filters.append_to(stmt);
        Ok(())
    }

    fn push_signal_filters(
        &self,
        filters: &mut Filters,
        asked: &Map<String, Value>,
    ) -> Result<(), AnalyticsApiError> {
        append_signal_filters(filters, self.sig, asked, self.req.hashed_addresses.as_ref())
    }

    fn push_group_by(&self, stmt: &mut Statement) {
        let mut by = self.columns.to_vec();
        if self.minute().is_some() {
            by.insert(0, MINUTE);
        }
        stmt.push_sql(&format!(" GROUP BY {}", by.join(", ")));
    }
}

fn push_time(stmt: &mut Statement, at: DateTime<Utc>) {
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(at));
}

/// The statement of the bars above a list: how many of its rows each bucket has, by `column`,
/// which the answer calls `line`.
pub(super) fn bars_statement(
    database: &str,
    sig: SignalSpec,
    req: &ScopedSignalRequest,
    bucket_minutes: u64,
    timezone: Option<&str>,
    (column, line): (&str, &str),
) -> Result<Statement, AnalyticsApiError> {
    let bucket = bucket_sql_expr(MINUTE, bucket_minutes, timezone);
    let mut stmt = Statement::from_sql(format!(
        "SELECT {bucket} AS {BUCKET}, {column} AS {line}, sum({COUNTED}) AS count FROM "
    ));
    CountedRows {
        database,
        sig,
        req,
        filters: &req.body,
        columns: &[column],
        by_minute: true,
    }
    .push_to(&mut stmt)?;
    push_newest_points(&mut stmt, &[line]);
    Ok(stmt)
}
