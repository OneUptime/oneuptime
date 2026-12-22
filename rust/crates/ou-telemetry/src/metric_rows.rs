//! Node's `AnalyticsDatabaseService.insertJsonRows`
//! (`Common/Server/Services/AnalyticsDatabaseService.ts`), as `MetricService`
//! and the other analytics services call it: rows as JSON objects, the way
//! Node's builders make them, inserted in one request with the settings
//! `getInsertJsonRowsSettings` gives.
//!
//! The rows go as `JSONEachRow`. Node sends `JSONCompactEachRowWithNames` by
//! default, which ClickHouse stores as the same rows (#12225).

use crate::pipelines::trim_js;
use chrono::{SecondsFormat, Utc};
use ou_config::EnvSource;
use ou_db_ch::{bare_identifier, ClickHouseClient, ClickHouseError};
use serde_json::Value;

/// `MetricService`'s table (`AnalyticsTableName.Metric`).
pub const METRIC_TABLE: &str = "MetricItemV3";

/// The variable of the ack mode of an async insert (`shouldWaitForAsyncInsert`).
pub const WAIT_FOR_ASYNC_INSERT_ENV: &str = "TELEMETRY_WAIT_FOR_ASYNC_INSERT";

/// How an insert is sent (Node's `InsertJsonRowsOptions`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InsertJsonRowsOptions {
    /// An explicit deduplication token. It makes the insert synchronous,
    /// unless the caller asks for an async insert, which then goes without it.
    pub dedup_token: Option<String>,
    /// Extra per-insert ClickHouse settings, merged last. A name given twice
    /// keeps the later value, at the first one's place, as a JS object does.
    pub clickhouse_settings: Vec<(String, String)>,
}

/// The settings an insert is sent with (`getInsertJsonRowsSettings`, #11536):
/// an explicit token makes the insert synchronous, carrying it; an insert the
/// caller asks to be async (`async_insert` = `1`) goes without its token; with
/// no token the insert is async, acked as `waits_for_async_insert` says. An
/// async insert never carries a token, whoever asked for one.
pub fn insert_json_rows_settings(
    options: &InsertJsonRowsOptions,
    waits_for_async_insert: bool,
) -> Vec<(String, String)> {
    let mut asked: Vec<(String, String)> = Vec::new();
    for (name, value) in &options.clickhouse_settings {
        assign(&mut asked, name, value);
    }
    let asks_for_async = asked
        .iter()
        .any(|(name, value)| name == "async_insert" && value == "1");

    if let Some(token) = options.dedup_token.as_deref().filter(|t| !t.is_empty()) {
        if !asks_for_async {
            assign(&mut asked, "async_insert", "0");
            assign(&mut asked, "insert_deduplication_token", token);
            return asked;
        }
    }

    let mut settings = vec![
        ("async_insert".to_string(), "1".to_string()),
        (
            "wait_for_async_insert".to_string(),
            if waits_for_async_insert { "1" } else { "0" }.to_string(),
        ),
    ];
    for (name, value) in &asked {
        assign(&mut settings, name, value);
    }
    settings.retain(|(name, _)| {
        name != "insert_deduplication_token" && name != "async_insert_deduplicate"
    });
    settings
}

/// `shouldWaitForAsyncInsert`, of the variable's value: an async insert waits
/// for its flush unless the value is `false` or `0`.
pub fn should_wait_for_async_insert(raw: Option<&str>) -> bool {
    let value = trim_js(raw.unwrap_or_default()).to_lowercase();
    value != "false" && value != "0"
}

/// `shouldWaitForAsyncInsert` read from `env`.
pub fn should_wait_for_async_insert_from_env(env: &EnvSource) -> bool {
    should_wait_for_async_insert(env.get(WAIT_FOR_ASYNC_INSERT_ENV))
}

/// `insertJsonRows` on `table`: nothing for no rows; otherwise one insert of
/// every row, with [`insert_json_rows_settings`] and the ack mode the
/// environment sets now. A failed insert is logged as Node logs it and
/// returned.
pub async fn insert_json_rows(
    ch: &ClickHouseClient,
    table: &str,
    rows: &[Value],
    options: &InsertJsonRowsOptions,
) -> Result<(), ClickHouseError> {
    let env = EnvSource::from_process_env().unwrap_or_default();
    insert_json_rows_with_env(ch, table, rows, options, &env).await
}

/// [`insert_json_rows`] reading [`WAIT_FOR_ASYNC_INSERT_ENV`] from `env`.
pub async fn insert_json_rows_with_env(
    ch: &ClickHouseClient,
    table: &str,
    rows: &[Value],
    options: &InsertJsonRowsOptions,
    env: &EnvSource,
) -> Result<(), ClickHouseError> {
    if rows.is_empty() {
        return Ok(());
    }
    let table = bare_identifier(table)?;
    let waits = should_wait_for_async_insert_from_env(env);
    let settings = settings_clause(&insert_json_rows_settings(options, waits))?;

    let mut body = String::new();
    for row in rows {
        body.push_str(&row.to_string());
        body.push('\n');
    }
    let statement = format!("INSERT INTO {table}{settings} FORMAT JSONEachRow\n{body}");

    match ch.execute(&statement).await {
        Ok(_) => {
            tracing::debug!(
                "ClickHouse insert succeeded for table {table} ({} rows, {} bytes) at {}",
                rows.len(),
                body.len(),
                now_iso()
            );
            Ok(())
        }
        Err(err) => {
            tracing::error!(
                "ClickHouse insert failed for table {table} at {}",
                now_iso()
            );
            tracing::error!("{err}");
            Err(err)
        }
    }
}

/// `MetricService.insertJsonRows(rows)`.
pub async fn insert_metric_rows(
    ch: &ClickHouseClient,
    rows: &[Value],
) -> Result<(), ClickHouseError> {
    insert_json_rows(ch, METRIC_TABLE, rows, &InsertJsonRowsOptions::default()).await
}

// Writes `value` under `name`: over the value it had, at its place, or last.
fn assign(settings: &mut Vec<(String, String)>, name: &str, value: &str) {
    match settings.iter_mut().find(|(held, _)| held == name) {
        Some((_, held)) => *held = value.to_string(),
        None => settings.push((name.to_string(), value.to_string())),
    }
}

// ` SETTINGS a = 1, b = 'text'`, of settings an insert always has: each name
// a bare identifier, each value a number as it is or a quoted string.
fn settings_clause(settings: &[(String, String)]) -> Result<String, ClickHouseError> {
    let mut parts = Vec::with_capacity(settings.len());
    for (name, value) in settings {
        let name = bare_identifier(name)?;
        parts.push(format!("{name} = {}", setting_literal(value)));
    }
    Ok(format!(" SETTINGS {}", parts.join(", ")))
}

fn setting_literal(value: &str) -> String {
    if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
        value.to_string()
    } else {
        format!("'{}'", value.replace('\\', "\\\\").replace('\'', "\\'"))
    }
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_for_async_insert_reads_isolated_env_source() {
        assert!(should_wait_for_async_insert_from_env(&EnvSource::new()));
        assert!(should_wait_for_async_insert_from_env(
            &EnvSource::from_pairs([(WAIT_FOR_ASYNC_INSERT_ENV, "true")])
        ));
        assert!(!should_wait_for_async_insert_from_env(
            &EnvSource::from_pairs([(WAIT_FOR_ASYNC_INSERT_ENV, "false")])
        ));
        assert!(!should_wait_for_async_insert_from_env(
            &EnvSource::from_pairs([(WAIT_FOR_ASYNC_INSERT_ENV, " 0 ")])
        ));
    }
}
