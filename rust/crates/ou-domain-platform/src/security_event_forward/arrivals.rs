//! The events a destination is sent, read from ClickHouse in the order they arrived.

use super::not_sent::Refused;
use super::SETUP_TEST_PRODUCT_NAME;
use crate::security_arrivals::{
    push_after_arrival_place, push_arrival_order, read_ch_date, read_page_end, ArrivalPlace,
};
use chrono::{DateTime, NaiveTime, TimeDelta, Utc};
use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, parse_datetime_str, ChParamType,
    ClickHouseClient, ParamOptions, QuerySettings, Statement,
};
use ou_security::siem_events::{
    read_security_event_record, SecurityEventRecord, SECURITY_EVENT_RECORD_COLUMNS,
};
use serde_json::Value;
use uuid::Uuid;

/// The events one read takes.
pub(super) const PAGE_SIZE: usize = 1000;
/// Events that happened this long before they arrived are not sent.
const LATE_EVENT_WINDOW: TimeDelta = TimeDelta::hours(24);
/// OCSF Findings, what "Detections only" sends.
const FINDINGS_CATEGORY_UID: i64 = 2;
const ORDER_COLUMNS: [&str; 1] = ["_id"];

/// Events that arrived: how many, and when the first and the last did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Arrived {
    pub(super) count: u64,
    pub(super) from: DateTime<Utc>,
    pub(super) to: DateTime<Utc>,
}

/// The events of a destination (`findArrivedEvents`).
pub(super) struct Arrivals<'a> {
    clickhouse: &'a ClickHouseClient,
    project_id: Uuid,
    findings_only: bool,
    excluded_products: [String; 2],
}

impl<'a> Arrivals<'a> {
    /// The project's detections, or all its events: neither those OneUptime read from the SIEM
    /// they would go to, whose product is `imported_product_name`, nor the setup test's.
    pub(super) fn new(
        clickhouse: &'a ClickHouseClient,
        project_id: Uuid,
        findings_only: bool,
        imported_product_name: &str,
    ) -> Self {
        Self {
            clickhouse,
            project_id,
            findings_only,
            excluded_products: [imported_product_name, SETUP_TEST_PRODUCT_NAME].map(str::to_string),
        }
    }

    fn push_project(&self, stmt: &mut Statement) {
        self.push_project_of(stmt, ".SecurityEventItemV1");
    }

    fn push_project_of(&self, stmt: &mut Statement, table: &str) {
        stmt.push_sql(" FROM ");
        stmt.push_identifier(self.clickhouse.database());
        stmt.push_sql(table);
        stmt.push_sql(" WHERE projectId = ");
        stmt.push_param(ChParamType::String, self.project_id.to_string());
    }

    fn push_condition(
        &self,
        stmt: &mut Statement,
        arrived_after: DateTime<Utc>,
        arrived_until: DateTime<Utc>,
    ) {
        self.push_project(stmt);
        stmt.push_sql(" AND time >= ");
        push_time(stmt, arrived_after - LATE_EVENT_WINDOW);
        self.push_arrival(stmt, arrived_after, arrived_until);
    }

    /// When an event arrived, and that it is one for the destination.
    fn push_arrival(
        &self,
        stmt: &mut Statement,
        arrived_after: DateTime<Utc>,
        arrived_until: DateTime<Utc>,
    ) {
        stmt.push_sql(" AND createdAt > ");
        stmt.push_param(
            ChParamType::DateTime,
            format_clickhouse_datetime(arrived_after),
        );
        stmt.push_sql(" AND createdAt <= ");
        stmt.push_param(
            ChParamType::DateTime,
            format_clickhouse_datetime(arrived_until),
        );
        if self.findings_only {
            stmt.push_sql(" AND categoryUid = ");
            stmt.push_param(ChParamType::Int64, FINDINGS_CATEGORY_UID.to_string());
        }
        stmt.push_sql(" AND NOT has(");
        stmt.push_text_array_param(&self.excluded_products, ParamOptions::plain());
        stmt.push_sql(", productName)");
    }

    /// Whether the destination is sent `record`: as [`Self::push_condition`] has it.
    pub(super) fn holds(&self, record: &SecurityEventRecord) -> bool {
        (!self.findings_only || record.category_uid == FINDINGS_CATEGORY_UID)
            && !self.excluded_products.contains(&record.product_name)
    }

    async fn rows(&self, statement: &Statement) -> Result<Vec<Value>, String> {
        self.clickhouse
            .query_statement_json_values(statement, &QuerySettings::background())
            .await
            .map_err(|e| format!("The security events to send could not be read: {e}"))
    }

    /// The next events of a window, after `after`, each with its place.
    pub(super) async fn page(
        &self,
        arrived_after: DateTime<Utc>,
        arrived_until: DateTime<Utc>,
        after: Option<&ArrivalPlace>,
    ) -> Result<Vec<(ArrivalPlace, SecurityEventRecord)>, String> {
        let mut stmt = select_records();
        self.push_condition(&mut stmt, arrived_after, arrived_until);
        if let Some(after) = after {
            push_after_arrival_place(&mut stmt, &ORDER_COLUMNS, after);
        }
        push_arrival_order(&mut stmt, &ORDER_COLUMNS);
        stmt.push_sql(" LIMIT ");
        stmt.push_param(ChParamType::Int64, PAGE_SIZE.to_string());
        let rows = self.rows(&stmt).await?;
        rows.iter()
            .filter_map(|row| match place_of(std::slice::from_ref(row)) {
                Ok(place) => place.map(|place| Ok((place, record_of(row)))),
                Err(error) => Some(Err(error)),
            })
            .collect()
    }

    /// The place of the `count`th event of a window, for a run before that kept only how many it
    /// had sent of it.
    pub(super) async fn place_of(
        &self,
        arrived_after: DateTime<Utc>,
        arrived_until: DateTime<Utc>,
        count: u64,
    ) -> Result<Option<ArrivalPlace>, String> {
        let mut stmt = Statement::from_sql("SELECT createdAt, _id");
        self.push_condition(&mut stmt, arrived_after, arrived_until);
        push_arrival_order(&mut stmt, &ORDER_COLUMNS);
        stmt.push_sql(" LIMIT 1 OFFSET ");
        stmt.push_param(ChParamType::Int64, count.saturating_sub(1).to_string());
        place_of(&self.rows(&stmt).await?)
    }

    /// The events that arrived in a time, after `after`: none when none did.
    pub(super) async fn arrived(
        &self,
        arrived_after: DateTime<Utc>,
        arrived_until: DateTime<Utc>,
        after: Option<&ArrivalPlace>,
    ) -> Result<Option<Arrived>, String> {
        let mut stmt = select_arrived();
        self.push_condition(&mut stmt, arrived_after, arrived_until);
        if let Some(after) = after {
            push_after_arrival_place(&mut stmt, &ORDER_COLUMNS, after);
        }
        Ok(arrived_of(&self.rows(&stmt).await?))
    }

    /// The events that arrived in a time and are not sent, as they had happened more than a day
    /// before it: none when none did.
    pub(super) async fn came_late(
        &self,
        arrived_after: DateTime<Utc>,
        arrived_until: DateTime<Utc>,
    ) -> Result<Option<Arrived>, String> {
        // The events are sorted by when they happened, which may be any time ago. What came late
        // of each day is counted as it is stored: that says since when, and mostly that none did.
        let mut stmt = Statement::from_sql(
            "SELECT minMerge(happenedFromState) AS happenedFrom, maxMerge(arrivedToState) AS arrivedTo",
        );
        self.push_project_of(&mut stmt, ".SecurityEventLateArrivalV1");
        stmt.push_sql(" AND day >= ");
        let day = arrived_after.date_naive().and_time(NaiveTime::MIN);
        stmt.push_param(
            ChParamType::DateTime,
            format_clickhouse_datetime(day.and_utc()),
        );
        let rows = self.rows(&stmt).await?;
        let date = |column: &str| read_ch_date(rows.first()?.get(column));
        let Some(happened_from) = date("happenedFrom")
            .filter(|_| date("arrivedTo").is_some_and(|arrived_to| arrived_to > arrived_after))
        else {
            return Ok(None);
        };
        let mut stmt = select_arrived();
        self.push_project(&mut stmt);
        stmt.push_sql(" AND time >= ");
        push_time(&mut stmt, happened_from);
        stmt.push_sql(" AND time < ");
        push_time(&mut stmt, arrived_after - LATE_EVENT_WINDOW);
        self.push_arrival(&mut stmt, arrived_after, arrived_until);
        Ok(arrived_of(&self.rows(&stmt).await?))
    }

    /// The events a SIEM refused before, those OneUptime still holds.
    pub(super) async fn refused(
        &self,
        events: &[Refused],
    ) -> Result<Vec<SecurityEventRecord>, String> {
        if events.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<String> = events.iter().map(|event| event.id.clone()).collect();
        let mut stmt = select_records();
        self.push_project(&mut stmt);
        // The rows are sorted by when the events happened, and are up to a week old.
        for (index, event) in events.iter().enumerate() {
            stmt.push_sql(if index == 0 {
                " AND (time = "
            } else {
                " OR time = "
            });
            push_time(&mut stmt, event.happened_at);
        }
        stmt.push_sql(") AND _id IN ");
        stmt.push_text_in_list(&ids, false);
        Ok(self.rows(&stmt).await?.iter().map(record_of).collect())
    }
}

fn select_records() -> Statement {
    Statement::from_sql(format!(
        "SELECT {}",
        SECURITY_EVENT_RECORD_COLUMNS.join(", ")
    ))
}

fn select_arrived() -> Statement {
    Statement::from_sql("SELECT toUInt32(count()) AS arrived, min(createdAt) AS arrivedFrom, max(createdAt) AS arrivedTo")
}

fn arrived_of(rows: &[Value]) -> Option<Arrived> {
    let row = rows.first()?;
    Some(Arrived {
        count: row.get("arrived")?.as_u64().filter(|count| *count > 0)?,
        from: read_ch_date(row.get("arrivedFrom"))?,
        to: read_ch_date(row.get("arrivedTo"))?,
    })
}

fn push_time(stmt: &mut Statement, at: DateTime<Utc>) {
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(at));
}

fn record_of(row: &Value) -> SecurityEventRecord {
    read_security_event_record(row, |text| parse_datetime_str(text).ok())
}

fn place_of(rows: &[Value]) -> Result<Option<ArrivalPlace>, String> {
    read_page_end(rows, &ORDER_COLUMNS, "security event")
}
