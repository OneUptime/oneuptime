//! When the content of stores is scanned next, after a change of what lets a scan read it.
//!
//! A store has its turn once in the project's scan interval, up to thirty days, and a turn in
//! which nothing lets the scan in is over like any other. So a change that lets one in makes the
//! stores due at once, in the transaction that writes it: a store's connection string or its own
//! switch, the project's switch, and a cloud connection that is turned on or raised to content
//! samples. An interval made shorter holds from the last scan on.
//!
//! Nothing is read for being due: the schedule takes the stores that are, a limited number at a
//! time, and asks itself whether each may be scanned.

use super::common::id_of;
use crate::data_security::cloud::runner::connection_data_security_level;
use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_db_pg::{
    DbError, HookContext, ModelHooks, OnUpdate, PgRow, PostgresErrorTranslator, UpdateBy,
};
use serde_json::Value;
use sqlx::PgConnection;
use std::sync::Arc;
use uuid::Uuid;

const INTERVAL: &str = "contentScanIntervalInHours";

/// What is changed: its stores' scans are due with it.
#[derive(Debug, Clone, Copy)]
pub(super) enum ScansDue {
    /// A store.
    Store,
    /// A project's Data Security settings.
    Project,
    /// A cloud connection.
    Connection,
}

impl ScansDue {
    /// The columns a change of which may let a scan in.
    const fn decided_by(self) -> &'static [&'static str] {
        match self {
            Self::Store => &["_id", "isContentScanEnabled", "connectionString"],
            Self::Project => &["projectId", "isContentScanEnabled", INTERVAL],
            Self::Connection => &["_id", "isEnabled", "config"],
        }
    }

    /// Has the stores' scans made due with an update that may let one in.
    pub(super) fn go_with(self, update_by: &mut UpdateBy) {
        // The first is only which record it is.
        let mut columns = self.decided_by().iter().skip(1);
        if columns.any(|column| update_by.data.contains_key(*column)) {
            update_by.writes.push(Arc::new(self));
        }
    }

    /// Whether the record, as it is, lets a scan read its stores, as far as it decides that.
    fn lets_in(self, record: &PgRow) -> bool {
        let is_on = |column: &str| record.get(column) == Some(&Value::Bool(true));
        match self {
            Self::Store | Self::Project => is_on("isContentScanEnabled"),
            Self::Connection => {
                is_on("isEnabled")
                    && connection_data_security_level(record.get("config")) == "content"
            }
        }
    }

    /// How many hours after its last scan a store is due since the change, where that may be
    /// sooner than before it.
    fn due_after(self, before: &PgRow, after: &PgRow) -> Option<i32> {
        let connection = |record: &PgRow| {
            let text = record.get("connectionString").and_then(Value::as_str);
            text.filter(|text| !text.is_empty()).map(str::to_string)
        };
        let given = connection(after);
        if given.is_some() && given != connection(before) {
            return Some(0);
        }
        if self.lets_in(after) && !self.lets_in(before) {
            return Some(0);
        }
        let hours = |record: &PgRow| record.get(INTERVAL).and_then(Value::as_i64);
        let interval = hours(after).filter(|is| hours(before).is_some_and(|was| *is < was))?;
        i32::try_from(interval).ok()
    }
}

#[async_trait]
impl WritesWithRecord for ScansDue {
    fn columns(&self) -> &'static [&'static str] {
        self.decided_by()
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        before: &PgRow,
        after: &PgRow,
    ) -> Result<(), DbError> {
        let (of, id) = match self {
            Self::Store => ("_id", "_id"),
            Self::Project => ("projectId", "projectId"),
            Self::Connection => ("cloudConnectionId", "_id"),
        };
        let id = id_of(after, id).and_then(|id| Uuid::parse_str(&id).ok());
        let Some((id, hours)) = id.zip(self.due_after(before, after)) else {
            return Ok(());
        };
        let sql = format!(
            r#"UPDATE "DataStore"
               SET "nextContentScanAt" = GREATEST($2, LEAST("nextContentScanAt",
                     COALESCE("contentScannedAt", $2) + make_interval(hours => $3)))
               WHERE "{of}" = $1 AND "nextContentScanAt" > $2 AND "deletedAt" IS NULL"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(Utc::now())
            .bind(hours)
            .execute(connection)
            .await
            .map(drop)
            .map_err(|error| PostgresErrorTranslator::translate_sqlx(&error, Some("DataStore")))
    }
}

/// What Data Security does with a changed cloud connection.
#[derive(Debug, Clone, Copy)]
pub(super) struct ConnectionScansDueHooks;

#[async_trait]
impl ModelHooks for ConnectionScansDueHooks {
    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        ScansDue::Connection.go_with(&mut update_by);
        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_change_that_lets_a_scan_in_makes_it_due() {
        let connection = |is_on: bool, level: &str| json!({ "isEnabled": is_on, "config": { "dataSecurity": level } });
        let store = |is_on: bool, text: Value| json!({ "isContentScanEnabled": is_on, "connectionString": text });
        let project = |is_on: bool, hours: i64| json!({ "isContentScanEnabled": is_on, "contentScanIntervalInHours": hours });
        for (of, before, after, due) in [
            (
                ScansDue::Connection,
                connection(true, "configuration"),
                connection(true, "content"),
                Some(0),
            ),
            (
                ScansDue::Connection,
                connection(false, "content"),
                connection(true, "content"),
                Some(0),
            ),
            (
                ScansDue::Connection,
                connection(true, "content"),
                connection(true, "content"),
                None,
            ),
            (
                ScansDue::Connection,
                connection(true, "content"),
                connection(true, "configuration"),
                None,
            ),
            (
                ScansDue::Connection,
                connection(false, "configuration"),
                connection(false, "content"),
                None,
            ),
            (
                ScansDue::Store,
                store(true, Value::Null),
                store(true, json!("sealed")),
                Some(0),
            ),
            (
                ScansDue::Store,
                store(false, json!("sealed")),
                store(true, json!("sealed")),
                Some(0),
            ),
            (
                ScansDue::Store,
                store(true, json!("sealed")),
                store(true, json!("")),
                None,
            ),
            (
                ScansDue::Project,
                project(false, 24),
                project(true, 24),
                Some(0),
            ),
            (
                ScansDue::Project,
                project(true, 720),
                project(true, 24),
                Some(24),
            ),
            (
                ScansDue::Project,
                project(true, 24),
                project(true, 720),
                None,
            ),
            (
                ScansDue::Project,
                project(true, 24),
                project(false, 24),
                None,
            ),
        ] {
            let row = |record: &Value| record.as_object().cloned().unwrap_or_default();
            assert_eq!(
                of.due_after(&row(&before), &row(&after)),
                due,
                "{before} to {after}"
            );
        }
    }
}
