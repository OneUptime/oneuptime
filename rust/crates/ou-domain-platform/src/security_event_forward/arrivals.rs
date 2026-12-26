//! The events a destination is sent, read from ClickHouse in the order they arrived.

use super::not_sent::Refused;
use super::SETUP_TEST_PRODUCT_NAME;
use crate::security_arrivals::{
    push_after_arrival_place, push_arrival_order, read_ch_date, read_page_end, ArrivalPlace,
};
use chrono::{DateTime, TimeDelta, Utc};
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
        stmt.push_sql(" FROM ");
        stmt.push_identifier(self.clickhouse.database());
        stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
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
        stmt.push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(arrived_after - LATE_EVENT_WINDOW),
        );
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
        let mut stmt =
            Statement::from_sql("SELECT toUInt32(count()) AS arrived, min(createdAt) AS arrivedFrom, max(createdAt) AS arrivedTo");
        self.push_condition(&mut stmt, arrived_after, arrived_until);
        if let Some(after) = after {
            push_after_arrival_place(&mut stmt, &ORDER_COLUMNS, after);
        }
        let rows = self.rows(&stmt).await?;
        Ok(rows.first().and_then(|row| {
            Some(Arrived {
                count: row.get("arrived")?.as_u64().filter(|count| *count > 0)?,
                from: read_ch_date(row.get("arrivedFrom"))?,
                to: read_ch_date(row.get("arrivedTo"))?,
            })
        }))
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
            let happened_at = format_clickhouse_datetime64(event.happened_at);
            stmt.push_param(ChParamType::DateTime64, happened_at);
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

fn record_of(row: &Value) -> SecurityEventRecord {
    read_security_event_record(row, |text| parse_datetime_str(text).ok())
}

fn place_of(rows: &[Value]) -> Result<Option<ArrivalPlace>, String> {
    read_page_end(rows, &ORDER_COLUMNS, "security event")
}
