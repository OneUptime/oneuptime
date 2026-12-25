//! Every cost of a period as a FOCUS 1.2 file (`CloudCostFocusExport`),
//! written as ClickHouse reads it: what `POST /cloud-cost/export` and
//! `oneuptime cloud-cost export` answer.
//!
//! The table keeps what each read of the bill changed, so a cost is the sum
//! of its rows, and the file has one row for it. The sums are read a day at a
//! time: a quarter of a large bill is never held whole, and the file goes out
//! from its first day on.
//!
//! The rows are the ones the caller's read scope of `CloudCostV1` reaches,
//! and each is named by its account: its billing account is the one its
//! connection reads through (an AWS role's account, a GCP billing export's
//! account), named by that account where the caller may read it, else by
//! the connection.

use super::accounts::{id_text, read_cost_accounts, refused_by_store};
use super::breakdown::{read_body_date, read_period};
use super::days::{to_window, CostWindow, CLOUD_COST_MAX_DAYS_BY_DAY};
use super::focus::{billing_account_id, focus_csv_header, focus_csv_line, focus_rows, FocusSource};
use super::reader::{json_number, json_text, CloudCostReader};
use crate::AnalyticsApiError;
use axum::body::Bytes;
use chrono::{DateTime, NaiveDate, Utc};
use futures::stream::{self, Stream};
use ou_db_ch::{ClickHouseClient, ClickHouseError, JsonRowStream, QuerySettings, Statement};
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_schema_ir::find_pg_table;
use ou_wire::LIMIT_PER_PROJECT;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use std::vec::IntoIter;

/// The most days one export covers: a quarter, as allocations read by day.
pub const CLOUD_COST_FOCUS_MAX_DAYS: i64 = CLOUD_COST_MAX_DAYS_BY_DAY;

/// The connection field a GCP billing export's table is kept in
/// (`GCP_BILLING_EXPORT_TABLE_FIELD_KEY`).
const GCP_BILLING_EXPORT_TABLE_FIELD_KEY: &str = "billingExportTable";

/// How many lines are written at a time.
const LINES_PER_CHUNK: usize = 500;

/// The columns an export reads, for the caller's column checks.
const EXPORT_COLUMNS: [&str; 12] = [
    "day",
    "provider",
    "accountId",
    "cloudAccountId",
    "service",
    "region",
    "resourceId",
    "cost",
    "amortizedCost",
    "netCost",
    "currency",
    "tags",
];

/// An account as a FOCUS row names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FocusAccount {
    /// Its ID in its cloud.
    pub account_id: String,
    /// What its cloud calls it, else what OneUptime does.
    pub account_name: String,
    /// The account its costs are billed to.
    pub billing_account_id: String,
    /// What that account is called, when known.
    pub billing_account_name: Option<String>,
}

fn first_filled<'a>(candidates: &[&'a str]) -> &'a str {
    candidates
        .iter()
        .find(|candidate| !candidate.is_empty())
        .copied()
        .unwrap_or_default()
}

/// The accounts the caller may read, by their OneUptime ID, with the
/// billing account each is billed to (`CloudCostFocusExport.loadAccounts`).
/// The connections are read as the server: a reader of costs may not read
/// every connection, and only their accounts' IDs and names are written.
pub async fn load_focus_accounts(
    pool: &PgPool,
    project_id: &str,
    props: &InteractionProps,
) -> Result<HashMap<String, FocusAccount>, AnalyticsApiError> {
    let accounts = read_cost_accounts(pool, project_id, props).await?;
    let mut connection_ids: Vec<String> = Vec::new();
    for account in &accounts {
        if let Some(id) = &account.cloud_connection_id {
            if !connection_ids.contains(id) {
                connection_ids.push(id.clone());
            }
        }
    }

    let mut config_of: HashMap<String, Map<String, Value>> = HashMap::new();
    let mut connection_name_of: HashMap<String, String> = HashMap::new();
    if !connection_ids.is_empty() {
        let table = find_pg_table("CloudConnection").ok_or_else(|| {
            AnalyticsApiError::Internal("CloudConnection missing from Schema-IR".to_string())
        })?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::without_key(),
        );
        let mut query = Map::new();
        query.insert(
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        );
        query.insert(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": connection_ids }),
        );
        let select = json!({ "_id": true, "name": true, "provider": true, "config": true });
        let rows = service
            .find_by(
                table,
                query,
                select.as_object(),
                None,
                0,
                LIMIT_PER_PROJECT,
                &InteractionProps::root(),
                false,
            )
            .await
            .map_err(refused_by_store)?
            .rows;
        for row in rows {
            let Some(id) = id_text(row.get("_id")) else {
                continue;
            };
            let config = match row.get("config") {
                Some(Value::Object(config)) => config.clone(),
                Some(Value::String(text)) => {
                    serde_json::from_str::<Map<String, Value>>(text).unwrap_or_default()
                }
                _ => Map::new(),
            };
            config_of.insert(id.clone(), config);
            connection_name_of.insert(
                id,
                row.get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            );
        }
    }

    let mut name_by_cloud_id: HashMap<String, String> = HashMap::new();
    for account in accounts
        .iter()
        .filter(|account| !account.account_id.is_empty())
    {
        name_by_cloud_id.insert(
            account.account_id.clone(),
            first_filled(&[
                &account.provider_account_name,
                &account.name,
                &account.account_id,
            ])
            .to_string(),
        );
    }

    let mut found: HashMap<String, FocusAccount> = HashMap::new();
    for account in &accounts {
        if account.id.is_empty() || account.account_id.is_empty() {
            continue;
        }
        let connection_id = account.cloud_connection_id.clone().unwrap_or_default();
        let config = config_of.get(&connection_id);
        let config_text = |key: &str| {
            config
                .and_then(|config| config.get(key))
                .and_then(Value::as_str)
        };
        let billing_account = billing_account_id(
            &account.provider,
            &account.account_id,
            config_text("roleArn"),
            config_text(GCP_BILLING_EXPORT_TABLE_FIELD_KEY),
        );
        let billing_account_name = name_by_cloud_id
            .get(&billing_account)
            .filter(|name| !name.is_empty())
            .or_else(|| {
                connection_name_of
                    .get(&connection_id)
                    .filter(|name| !name.is_empty())
            })
            .cloned();
        found.insert(
            account.id.clone(),
            FocusAccount {
                account_id: account.account_id.clone(),
                account_name: first_filled(&[
                    &account.provider_account_name,
                    &account.name,
                    &account.account_id,
                ])
                .to_string(),
                billing_account_id: billing_account,
                billing_account_name,
            },
        );
    }
    Ok(found)
}

/// A FOCUS export's request, read.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportRequest {
    /// The days it covers.
    pub window: CostWindow,
    /// The accounts it covers; every one when `None`.
    pub cloud_account_ids: Option<Vec<String>>,
}

/// A value the body holds: absent and null alike are nothing.
fn field<'a>(body: &'a Map<String, Value>, name: &str) -> Option<&'a Value> {
    body.get(name).filter(|value| !value.is_null())
}

/// An export's body (`readExportWindow` and the route's account check):
/// its dates, else its period, last month when it sends neither. Besides
/// Node's fields it reads the Rust CLI's `accountIds`.
pub fn read_export_body(
    body: &Map<String, Value>,
    now: DateTime<Utc>,
) -> Result<ExportRequest, AnalyticsApiError> {
    let window = if field(body, "startDate").is_some() || field(body, "endDate").is_some() {
        let dates_refused = |_| {
            AnalyticsApiError::BadData(
                "Send startDate and endDate as dates, such as 2026-11-01 and 2026-11-30."
                    .to_string(),
            )
        };
        let start = read_body_date(field(body, "startDate"), "startDate").map_err(dates_refused)?;
        let end = read_body_date(field(body, "endDate"), "endDate").map_err(dates_refused)?;
        to_window(start, end).map_err(AnalyticsApiError::BadData)?
    } else {
        let period = field(body, "period")
            .map_or_else(
                || "last-month".to_string(),
                |value| match value {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                },
            )
            .trim()
            .to_lowercase();
        // An export knows the breakdown's periods and "month-to-date".
        let period = (period != "mtd")
            .then(|| read_period(&period))
            .flatten()
            .ok_or_else(|| {
                AnalyticsApiError::BadData(
                    "Send period as this-month, last-month, last-week or last-30-days, or send startDate and endDate."
                        .to_string(),
                )
            })?;
        super::days::breakdown_period_window(period, now)
    };

    let cloud_account_ids =
        match field(body, "cloudAccountIds").or_else(|| field(body, "accountIds")) {
            None => None,
            Some(Value::Array(items)) => Some(
                items
                    .iter()
                    .map(|item| {
                        let text = match item {
                            Value::String(text) => text.trim().to_string(),
                            _ => String::new(),
                        };
                        uuid::Uuid::parse_str(&text)
                            .map(|id| id.to_string())
                            .map_err(|_| {
                                AnalyticsApiError::BadData(
                                    "Send each of cloudAccountIds as an ID.".to_string(),
                                )
                            })
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            Some(_) => {
                return Err(AnalyticsApiError::BadData(
                    "Send cloudAccountIds as a list of IDs.".to_string(),
                ))
            }
        };
    if window.days() > CLOUD_COST_FOCUS_MAX_DAYS {
        return Err(too_long());
    }
    Ok(ExportRequest {
        window,
        cloud_account_ids,
    })
}

/// What an export of more days than it covers is told.
fn too_long() -> AnalyticsApiError {
    AnalyticsApiError::BadData(format!(
        "A FOCUS export covers at most {CLOUD_COST_FOCUS_MAX_DAYS} days. Export a month or a quarter at a time."
    ))
}

/// What the export reads from: the costs as the caller may read them, a day
/// at a time, and the accounts that name them.
#[derive(Debug)]
struct ExportState {
    client: ClickHouseClient,
    /// The reads of the days that follow.
    days: IntoIter<Statement>,
    /// The day being read.
    rows: Option<JsonRowStream>,
    accounts: HashMap<String, FocusAccount>,
    is_header_written: bool,
}

impl ExportState {
    /// Asks for the next day's costs; `false` when there is no day left.
    async fn start_next_day(&mut self) -> Result<bool, ClickHouseError> {
        // The day before gives its connection back first.
        self.rows = None;
        let Some(day) = self.days.next() else {
            return Ok(false);
        };
        let settings = QuerySettings {
            max_execution_time_secs: Some(300),
            max_threads: Some(4),
            ..QuerySettings::default()
        };
        self.rows = Some(
            self.client
                .stream_statement_json_rows(&day, &settings)
                .await?,
        );
        Ok(true)
    }

    /// The next cost, of this day or of the first one after it that has any.
    async fn next_cost(&mut self) -> Result<Option<Value>, ClickHouseError> {
        loop {
            if let Some(rows) = self.rows.as_mut() {
                if let Some(row) = rows.next_row().await? {
                    return Ok(Some(row));
                }
            }
            if !self.start_next_day().await? {
                return Ok(None);
            }
        }
    }
}

/// The read of one day's costs, each the sum of its rows, told apart as the
/// writer of the costs tells them apart. What is left of a cost that was
/// taken back, as under a resource's former tags, is the rounding of sums:
/// the writer keeps nothing under a millionth either.
fn costs_of_day(
    reader: &CloudCostReader<'_>,
    query: &Map<String, Value>,
    day: NaiveDate,
) -> Result<Statement, AnalyticsApiError> {
    let window = CostWindow {
        start: day,
        last_day: day,
    };
    let columns: Vec<String> = EXPORT_COLUMNS.iter().map(ToString::to_string).collect();
    let mut statement = Statement::from_sql(
        "SELECT toString(toDate(day)) AS focus_day, any(provider) AS focus_provider, any(accountId) AS focus_account_id, toString(cloudAccountId) AS focus_cloud_account_id, service AS focus_service, region AS focus_region, resourceId AS focus_resource_id, toString(sum(cost)) AS focus_cost, toString(sum(amortizedCost)) AS focus_amortized_cost, toString(sum(netCost)) AS focus_net_cost, currency AS focus_currency, tags AS focus_tags",
    );
    statement.append(&reader.scoped_statement(
        query.clone(),
        window.start_at(),
        window.end_at(),
        &columns,
    )?);
    statement.push_sql(
        " GROUP BY focus_day, focus_cloud_account_id, focus_service, focus_region, focus_resource_id, focus_currency, focus_tags",
    );
    statement.push_sql(
        " HAVING abs(sum(cost)) >= 0.000001 OR abs(sum(amortizedCost)) >= 0.000001 OR abs(sum(netCost)) >= 0.000001",
    );
    statement.push_sql(
        " ORDER BY focus_day, focus_cloud_account_id, focus_service, focus_region, focus_resource_id, focus_currency",
    );
    Ok(statement)
}

/// A row ClickHouse answered, as the FOCUS rows' source.
fn to_source(row: &Value, accounts: &HashMap<String, FocusAccount>) -> FocusSource {
    let account = accounts.get(
        &json_text(row.get("focus_cloud_account_id"))
            .trim()
            .to_lowercase(),
    );
    let account_id = json_text(row.get("focus_account_id"));
    let tags = match row.get("focus_tags") {
        Some(Value::Object(tags)) => tags
            .iter()
            .map(|(key, value)| (key.clone(), Value::String(json_text(Some(value)))))
            .collect(),
        _ => Map::new(),
    };
    FocusSource {
        day: json_text(row.get("focus_day")),
        provider: json_text(row.get("focus_provider")),
        account_id: account
            .map_or_else(|| account_id.clone(), |account| account.account_id.clone()),
        account_name: account.map_or_else(
            || account_id.clone(),
            |account| account.account_name.clone(),
        ),
        billing_account_id: account.map_or_else(
            || account_id.clone(),
            |account| account.billing_account_id.clone(),
        ),
        billing_account_name: account.and_then(|account| account.billing_account_name.clone()),
        service: json_text(row.get("focus_service")),
        region: json_text(row.get("focus_region")),
        resource_id: json_text(row.get("focus_resource_id")),
        currency: json_text(row.get("focus_currency")),
        cost: json_number(row.get("focus_cost")),
        amortized_cost: json_number(row.get("focus_amortized_cost")),
        net_cost: json_number(row.get("focus_net_cost")),
        tags,
    }
}

/// The export's file, as it is written: its header, then its lines, a few
/// hundred at a time. ClickHouse is asked for the first day before the file
/// starts, so a read it refuses is answered as an error; a read that fails
/// once the file has started ends it broken, so a half file is not passed off
/// as whole
/// (`CloudCostFocusExport.write` and the route's `res.destroy`).
pub async fn start_focus_export(
    reader: &CloudCostReader<'_>,
    pool: &PgPool,
    project_id: &str,
    props: &InteractionProps,
    request: &ExportRequest,
) -> Result<impl Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static, AnalyticsApiError> {
    if request.window.days() > CLOUD_COST_FOCUS_MAX_DAYS {
        return Err(too_long());
    }
    let accounts = load_focus_accounts(pool, project_id, props).await?;

    let mut query = Map::new();
    if let Some(ids) = request
        .cloud_account_ids
        .as_ref()
        .filter(|ids| !ids.is_empty())
    {
        query.insert(
            "cloudAccountId".to_string(),
            if let [only] = ids.as_slice() {
                Value::String(only.clone())
            } else {
                json!({ "_type": "Includes", "value": ids })
            },
        );
    }
    let days = request
        .window
        .start
        .iter_days()
        .take_while(|day| *day <= request.window.last_day)
        .map(|day| costs_of_day(reader, &query, day))
        .collect::<Result<Vec<_>, _>>()?;

    let mut state = ExportState {
        client: reader.client().clone(),
        days: days.into_iter(),
        rows: None,
        accounts,
        is_header_written: false,
    };
    state.start_next_day().await?;
    Ok(stream::unfold(Some(state), |state| async move {
        let mut state = state?;
        if !state.is_header_written {
            state.is_header_written = true;
            return Some((Ok(Bytes::from(focus_csv_header())), Some(state)));
        }
        let mut chunk = String::new();
        let mut lines = 0_usize;
        loop {
            match state.next_cost().await {
                Ok(Some(row)) => {
                    for focus_row in focus_rows(&to_source(&row, &state.accounts)) {
                        chunk.push_str(&focus_csv_line(&focus_row));
                        lines += 1;
                    }
                    if lines >= LINES_PER_CHUNK {
                        return Some((Ok(Bytes::from(chunk)), Some(state)));
                    }
                }
                Ok(None) => {
                    return (!chunk.is_empty()).then(|| (Ok(Bytes::from(chunk)), None));
                }
                Err(err) => {
                    tracing::warn!(error = %err, "a FOCUS export broke off: the file is ended broken");
                    return Some((Err(std::io::Error::other(err.to_string())), None));
                }
            }
        }
    }))
}

/// What the export's file is called (`getCloudCostFileName`).
pub fn export_file_name(window: &CostWindow) -> String {
    let (start, last_day) = window.day_texts();
    super::csv::FileName {
        what: "cloud-costs-focus-1.2",
        start: Some(&start),
        last_day: Some(&last_day),
        ..super::csv::FileName::default()
    }
    .to_file_name()
}

#[cfg(test)]
mod tests {
    use super::super::breakdown::parse_js_date;
    use super::*;

    fn read(value: Value) -> Result<ExportRequest, AnalyticsApiError> {
        let now = parse_js_date("2026-12-16T10:00:00Z").unwrap_or_default();
        read_export_body(value.as_object().unwrap_or(&Map::new()), now)
    }

    fn refusal(value: Value) -> String {
        match read(value) {
            Err(err) => err.to_string(),
            Ok(request) => format!("read {request:?}"),
        }
    }

    #[test]
    fn an_export_is_last_month_unless_told_otherwise() -> Result<(), AnalyticsApiError> {
        let request = read(json!({}))?;
        assert_eq!(
            request.window.day_texts(),
            ("2026-11-01".to_string(), "2026-11-30".to_string())
        );
        assert_eq!(request.cloud_account_ids, None);
        let request = read(json!({
            "period": null, "startDate": "2026-10-01", "endDate": "2026-10-31",
            "accountIds": ["77777777-7777-4777-8777-777777777777"],
        }))?;
        assert_eq!(
            request.window.day_texts(),
            ("2026-10-01".to_string(), "2026-10-31".to_string())
        );
        assert_eq!(
            request.cloud_account_ids,
            Some(vec!["77777777-7777-4777-8777-777777777777".to_string()])
        );
        assert_eq!(
            export_file_name(&request.window),
            "cloud-costs-focus-1.2-2026-10-01-to-2026-10-31.csv"
        );
        Ok(())
    }

    #[test]
    fn an_export_body_is_refused_with_what_to_fix() {
        assert_eq!(
            refusal(json!({"startDate": "2026-10-01"})),
            "Send startDate and endDate as dates, such as 2026-11-01 and 2026-11-30."
        );
        assert_eq!(
            refusal(json!({"period": "mtd"})),
            "Send period as this-month, last-month, last-week or last-30-days, or send startDate and endDate."
        );
        assert_eq!(
            refusal(json!({"cloudAccountIds": "all"})),
            "Send cloudAccountIds as a list of IDs."
        );
        assert_eq!(
            refusal(json!({"cloudAccountIds": ["nope"]})),
            "Send each of cloudAccountIds as an ID."
        );
        assert!(read(json!({"period": "month-to-date"})).is_ok());
    }
}
