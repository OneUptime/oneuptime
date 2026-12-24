//! The project's cloud accounts a person may read
//! (`CloudCostServerReader.readCloudCostAccounts`), and the currency their
//! figures are counted in (`getCloudCostAccountsCurrency`).

use super::summary::{read_summary_currency, totals_currency, CostSummaryCurrency};
use crate::AnalyticsApiError;
use ou_db_pg::{DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_schema_ir::find_pg_table;
use ou_wire::LIMIT_PER_PROJECT;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;

/// A cloud account as cost reads name it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CostAccount {
    /// Its OneUptime ID.
    pub id: String,
    /// What OneUptime calls it.
    pub name: String,
    /// Its ID in its cloud.
    pub account_id: String,
    /// aws, azure or gcp.
    pub provider: String,
    /// What its cloud calls it.
    pub provider_account_name: String,
    /// Its cost summary (`CloudAccount.costSummary`).
    pub cost_summary: Option<Value>,
    /// Its savings summary (`CloudAccount.savingsSummary`).
    pub savings_summary: Option<Value>,
    /// The connection that reads it.
    pub cloud_connection_id: Option<String>,
}

impl CostAccount {
    /// What a report and a breakdown call it: its name, else its cloud ID.
    pub fn display_name(&self) -> &str {
        if self.name.is_empty() {
            &self.account_id
        } else {
            &self.name
        }
    }

    /// What its summary says of its currency.
    pub fn summary_currency(&self) -> Option<CostSummaryCurrency> {
        read_summary_currency(self.cost_summary.as_ref())
    }
}

/// A refusal of the Postgres layer, in its own status and words, as the
/// route's `next(error)` answers it; a store that failed is the server's
/// fault, and its words stay in the log.
pub fn refused_by_store(err: DbError) -> AnalyticsApiError {
    match err {
        DbError::Database(message) => AnalyticsApiError::Internal(message),
        DbError::BadData(message) => AnalyticsApiError::BadData(message),
        DbError::NotAuthenticated(message) => AnalyticsApiError::NotAuthenticated(message),
        DbError::NotAuthorized(message) => AnalyticsApiError::NotAuthorized(message),
        DbError::NotFound(message) => AnalyticsApiError::NotFound(message),
        DbError::QueryTimeout(message) => AnalyticsApiError::Timeout(message),
        other => AnalyticsApiError::Refused(other.exception_code(), other.to_string()),
    }
}

/// An ID as a row holds it: text, or an object holding it.
pub fn id_text(value: Option<&Value>) -> Option<String> {
    let value = value?;
    let text = value.as_str().or_else(|| {
        value
            .as_object()
            .and_then(|object| object.get("value").or_else(|| object.get("_id")))
            .and_then(Value::as_str)
    })?;
    let text = text.trim().to_lowercase();
    (!text.is_empty()).then_some(text)
}

fn text_of(row: &Map<String, Value>, column: &str) -> String {
    row.get(column)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn json_of(row: &Map<String, Value>, column: &str) -> Option<Value> {
    match row.get(column) {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => serde_json::from_str(text).ok(),
        Some(value) => Some(value.clone()),
    }
}

/// The project's accounts `props` may read, by name.
pub async fn read_cost_accounts(
    pool: &PgPool,
    project_id: &str,
    props: &InteractionProps,
) -> Result<Vec<CostAccount>, AnalyticsApiError> {
    let table = find_pg_table("CloudAccount").ok_or_else(|| {
        AnalyticsApiError::Internal("CloudAccount missing from Schema-IR".to_string())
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
    let select = json!({
        "_id": true,
        "name": true,
        "accountId": true,
        "provider": true,
        "providerAccountName": true,
        "costSummary": true,
        "savingsSummary": true,
        "cloudConnectionId": true,
    });
    let sort = json!({ "name": "ASC" });
    let rows = service
        .find_by(
            table,
            query,
            select.as_object(),
            sort.as_object(),
            0,
            LIMIT_PER_PROJECT,
            props,
            false,
        )
        .await
        .map_err(refused_by_store)?
        .rows;
    Ok(rows
        .iter()
        .filter_map(|row| {
            Some(CostAccount {
                id: id_text(row.get("_id"))?,
                name: text_of(row, "name"),
                account_id: text_of(row, "accountId"),
                provider: text_of(row, "provider"),
                provider_account_name: text_of(row, "providerAccountName"),
                cost_summary: json_of(row, "costSummary"),
                savings_summary: json_of(row, "savingsSummary"),
                cloud_connection_id: id_text(row.get("cloudConnectionId")),
            })
        })
        .collect())
}

/// The currency the figures are in when none is asked: the one most of the
/// accounts read are billed in, or US dollars where their clouds convert
/// enough of them (`getCloudCostAccountsCurrency`).
pub fn accounts_currency(accounts: &[CostAccount]) -> String {
    let summaries: Vec<CostSummaryCurrency> = accounts
        .iter()
        .filter_map(CostAccount::summary_currency)
        .collect();
    totals_currency(summaries.iter()).to_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cost_account_display_name_and_store_error_mapping_cover_all_variants() {
        let named = CostAccount {
            id: "1".into(),
            name: "Prod AWS".into(),
            account_id: "123456789012".into(),
            provider: "aws".into(),
            provider_account_name: String::new(),
            cost_summary: None,
            savings_summary: None,
            cloud_connection_id: None,
        };
        assert_eq!(named.display_name(), "Prod AWS");
        let unnamed = CostAccount {
            name: String::new(),
            ..named
        };
        assert_eq!(unnamed.display_name(), "123456789012");

        for err in [
            DbError::Database("db".into()),
            DbError::BadData("bd".into()),
            DbError::NotAuthenticated("na".into()),
            DbError::NotAuthorized("nz".into()),
            DbError::NotFound("nf".into()),
            DbError::QueryTimeout("to".into()),
            DbError::PaymentRequired("pr".into()),
        ] {
            let _ = refused_by_store(err).exception_code();
        }
    }
}
