//! The costs' sums, read as a caller may read them (`CloudCostBreakdowns`'
//! reads through `CloudCostService.aggregateBy`).
//!
//! Every read is a plain sum over `CloudCostV1`, in one currency: in US
//! dollars every cost's dollars, in any other the costs billed in it. The
//! caller's read scope narrows each read, as it narrows every read of the
//! table.

use super::numbers::sum_of;
use super::summary::is_usd;
use crate::caller::caller_of;
use crate::read_scope::{PgResourceScopeStore, ReadScopes};
use crate::scope::{authorize_and_scope_query, CallerContext, OperationKind};
use crate::AnalyticsApiError;
use chrono::{DateTime, Utc};
use ou_db_ch::{
    format_clickhouse_datetime, ChParamType, ClickHouseClient, ParamOptions, QuerySettings,
    Statement, StatementGenerator,
};
use ou_db_pg::InteractionProps;
use ou_schema_ir::{find_ch_table, ChTableDescriptor};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::Arc;

/// The cost basis figures are on (`CloudCostBasis`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Basis {
    /// Each charge on the day it was billed.
    Billed,
    /// Commitment fees spread over what they cover.
    Amortized,
    /// Amortized, less credits, refunds and discounts.
    Net,
}

impl Basis {
    /// The basis a value names, `None` for any other value.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "billed" => Some(Self::Billed),
            "amortized" => Some(Self::Amortized),
            "net" => Some(Self::Net),
            _ => None,
        }
    }

    /// The basis a stored text names, when it names one.
    pub fn read(value: Option<&str>) -> Option<Self> {
        value.and_then(Self::parse)
    }

    /// The basis as a value: billed, amortized or net.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Billed => "billed",
            Self::Amortized => "amortized",
            Self::Net => "net",
        }
    }

    /// The column figures on this basis are read from, in US dollars for
    /// figures in them (`getCloudCostColumn`).
    pub fn column(self, currency: &str) -> &'static str {
        match (self, is_usd(currency)) {
            (Self::Billed, false) => "cost",
            (Self::Amortized, false) => "amortizedCost",
            (Self::Net, false) => "netCost",
            (Self::Billed, true) => "costInUsd",
            (Self::Amortized, true) => "amortizedCostInUsd",
            (Self::Net, true) => "netCostInUsd",
        }
    }
}

/// The basis a project's figures are on unless asked for another
/// (`CLOUD_COST_DEFAULT_BASIS`).
pub const CLOUD_COST_DEFAULT_BASIS: Basis = Basis::Amortized;

/// The basis a project's costs are shown on (`CloudCostSettingService.getCostBasisOfProject`).
pub async fn project_cost_basis(
    pool: &PgPool,
    project_id: &str,
) -> Result<Basis, AnalyticsApiError> {
    let basis: Option<Option<String>> = sqlx::query_scalar(
        r#"SELECT "costBasis" FROM "CloudCostSetting" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL ORDER BY "createdAt" ASC LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|err| AnalyticsApiError::Internal(format!("reading the project's cost basis: {err}")))?;
    Ok(basis
        .flatten()
        .and_then(|basis| Basis::parse(&basis))
        .unwrap_or(CLOUD_COST_DEFAULT_BASIS))
}

/// What a read covers (`CloudCostScope`).
#[derive(Debug, Clone)]
pub struct CostScope {
    /// The accounts read (`CloudAccount` IDs); every account when `None`.
    pub cloud_account_ids: Option<Vec<String>>,
    /// One resource's costs, by the key its cloud bills it under.
    pub resource_id: Option<String>,
    /// Only these services' costs, when given.
    pub services: Option<Vec<String>>,
    /// The currency the figures are in.
    pub currency: String,
    /// The first moment read.
    pub start: DateTime<Utc>,
    /// The last moment read.
    pub end: DateTime<Utc>,
    /// The basis the figures are on.
    pub basis: Basis,
}

/// A sum of costs by some of their columns.
#[derive(Debug, Clone, PartialEq)]
pub struct CostSum {
    /// Each column grouped by, and its value.
    pub keys: BTreeMap<String, String>,
    /// The day, "2026-11-02", for a read by the day.
    pub day: Option<String>,
    /// What the costs came to.
    pub value: f64,
}

impl CostSum {
    /// The value of a column grouped by, "" when it has none.
    pub fn key(&self, column: &str) -> &str {
        self.keys.get(column).map_or("", String::as_str)
    }
}

/// The columns a cost can be grouped by.
const GROUP_COLUMNS: [&str; 6] = [
    "service",
    "region",
    "cloudAccountId",
    "resourceId",
    "accountId",
    "provider",
];

/// Reads `CloudCostV1` sums as one caller may read them.
#[derive(Debug, Clone, Copy)]
pub struct CloudCostReader<'a> {
    client: &'a ClickHouseClient,
    caller: &'a CallerContext,
}

/// Who reads the costs as `props` may - a person a report is read for,
/// with their own permissions - narrowed to what their grants reach of
/// `CloudCostV1`, as a request of theirs would be.
pub async fn caller_reading_as(
    props: &InteractionProps,
    pool: &PgPool,
) -> Result<CallerContext, AnalyticsApiError> {
    let scopes = ReadScopes::new(Arc::new(PgResourceScopeStore::new(pool.clone())));
    scopes
        .scope_to_table(caller_of(props), cloud_cost_table()?, OperationKind::Read)
        .await
}

/// The `CloudCostV1` table.
pub fn cloud_cost_table() -> Result<&'static ChTableDescriptor, AnalyticsApiError> {
    find_ch_table("CloudCostV1").ok_or_else(|| {
        AnalyticsApiError::Internal("CloudCostV1 missing from Schema-IR".to_string())
    })
}

/// What a ClickHouse value reads as a figure: a number, or a number as text.
pub fn json_number(value: Option<&Value>) -> f64 {
    let number = match value {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0),
        Some(Value::String(text)) => text.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    };
    if number.is_finite() {
        number
    } else {
        0.0
    }
}

/// What a ClickHouse value reads as text.
pub fn json_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

impl<'a> CloudCostReader<'a> {
    /// Reads through `client` as `caller`, already scoped to `CloudCostV1`.
    pub const fn new(client: &'a ClickHouseClient, caller: &'a CallerContext) -> Self {
        Self { client, caller }
    }

    /// The statement's `FROM ... WHERE ...`: the scope's costs the caller may read.
    pub fn scoped_from(
        &self,
        scope: &CostScope,
        columns: &[String],
    ) -> Result<Statement, AnalyticsApiError> {
        let mut query = Map::new();
        if !is_usd(&scope.currency) {
            query.insert(
                "currency".to_string(),
                Value::String(scope.currency.clone()),
            );
        }
        if let Some(ids) = scope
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
        if let Some(resource_id) = scope.resource_id.as_ref().filter(|id| !id.is_empty()) {
            query.insert("resourceId".to_string(), Value::String(resource_id.clone()));
        }
        if let Some(services) = scope.services.as_ref() {
            query.insert(
                "service".to_string(),
                json!({ "_type": "Includes", "value": services }),
            );
        }
        self.scoped_statement(query, scope.start, scope.end, columns)
    }

    /// ` FROM <db>.CloudCostV1 WHERE ...` for `query` and the days from
    /// `start` to `end`, narrowed to what the caller may read
    /// (`CloudCostService.getScopedWhere`).
    pub fn scoped_statement(
        &self,
        mut query: Map<String, Value>,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        columns: &[String],
    ) -> Result<Statement, AnalyticsApiError> {
        let table = cloud_cost_table()?;
        authorize_and_scope_query(self.caller, table, OperationKind::Read, &mut query, columns)?;
        let where_statement = StatementGenerator::new(table, self.client.database())
            .to_where_statement(&query, None)?;

        let mut statement = Statement::new();
        statement.push_sql(" FROM ");
        statement.push_identifier(self.client.database());
        statement.push_sql(".CloudCostV1 WHERE TRUE");
        statement.append(&where_statement);
        statement.push_sql(" AND day >= ");
        statement.push_param(ChParamType::DateTime, format_clickhouse_datetime(start));
        statement.push_sql(" AND day <= ");
        statement.push_param(ChParamType::DateTime, format_clickhouse_datetime(end));
        Ok(statement)
    }

    /// The ClickHouse client the reads go to.
    pub const fn client(&self) -> &'a ClickHouseClient {
        self.client
    }

    /// The scope's costs summed by `group_by` (each a column of the costs),
    /// over the whole window or, `by_day`, day by day.
    pub async fn sums(
        &self,
        scope: &CostScope,
        group_by: &[&str],
        by_day: bool,
    ) -> Result<Vec<CostSum>, AnalyticsApiError> {
        if let Some(column) = group_by
            .iter()
            .find(|column| !GROUP_COLUMNS.contains(column))
        {
            return Err(AnalyticsApiError::Internal(format!(
                "costs are not grouped by {column}"
            )));
        }
        let value_column = scope.basis.column(&scope.currency);
        let mut columns: Vec<String> = group_by.iter().map(ToString::to_string).collect();
        columns.push(value_column.to_string());
        columns.push("day".to_string());

        // The columns are this file's own (GROUP_COLUMNS, Basis::column): written as they are.
        let mut statement = Statement::from_sql("SELECT ");
        for column in group_by {
            statement.push_sql(&format!("{column} AS group_{column}, "));
        }
        if by_day {
            statement.push_sql("toString(toDate(day)) AS group_day, ");
        }
        statement.push_sql(&format!("sum({value_column}) AS value"));
        statement.append(&self.scoped_from(scope, &columns)?);
        let mut grouped: Vec<String> = group_by
            .iter()
            .map(|column| format!("group_{column}"))
            .collect();
        if by_day {
            grouped.push("group_day".to_string());
        }
        if !grouped.is_empty() {
            statement.push_sql(&format!(" GROUP BY {}", grouped.join(", ")));
        }

        let rows = self
            .client
            .query_statement_json_values(&statement, &QuerySettings::interactive())
            .await?;
        Ok(rows
            .iter()
            .map(|row| CostSum {
                keys: group_by
                    .iter()
                    .map(|column| {
                        (
                            (*column).to_string(),
                            json_text(row.get(format!("group_{column}").as_str())),
                        )
                    })
                    .collect(),
                day: by_day.then(|| json_text(row.get("group_day"))),
                value: json_number(row.get("value")),
            })
            .collect())
    }

    /// The scope's costs summed by one tag's value - "" for the costs
    /// without it - and, `by_place`, by account and Region too
    /// (`readCloudCostTagRows`).
    pub async fn tag_sums(
        &self,
        scope: &CostScope,
        tag_key: &str,
        by_place: bool,
    ) -> Result<Vec<CostSum>, AnalyticsApiError> {
        let value_column = scope.basis.column(&scope.currency);
        let mut columns = vec![
            value_column.to_string(),
            "day".to_string(),
            "tags".to_string(),
        ];
        if by_place {
            columns.push("accountId".to_string());
            columns.push("region".to_string());
        }
        let mut statement = Statement::from_sql("SELECT tags[");
        statement.push_text_param(tag_key, ParamOptions::plain());
        statement.push_sql("] AS group_tag, ");
        if by_place {
            statement.push_sql("accountId AS group_accountId, region AS group_region, ");
        }
        statement.push_sql(&format!("sum({value_column}) AS value"));
        statement.append(&self.scoped_from(scope, &columns)?);
        statement.push_sql(" GROUP BY group_tag");
        if by_place {
            statement.push_sql(", group_accountId, group_region");
        }
        let rows = self
            .client
            .query_statement_json_values(&statement, &QuerySettings::interactive())
            .await?;
        Ok(rows
            .iter()
            .map(|row| {
                let mut keys = BTreeMap::new();
                keys.insert("tag".to_string(), json_text(row.get("group_tag")));
                if by_place {
                    keys.insert(
                        "accountId".to_string(),
                        json_text(row.get("group_accountId")),
                    );
                    keys.insert("region".to_string(), json_text(row.get("group_region")));
                }
                CostSum {
                    keys,
                    day: None,
                    value: json_number(row.get("value")),
                }
            })
            .collect())
    }

    /// What the scope's costs came to.
    pub async fn total(&self, scope: &CostScope) -> Result<f64, AnalyticsApiError> {
        Ok(sum_of(
            self.sums(scope, &[], false)
                .await?
                .iter()
                .map(|sum| sum.value),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_basis_reads_its_column_and_dollars_their_own() {
        assert_eq!(Basis::Billed.column("eur"), "cost");
        assert_eq!(Basis::Amortized.column("EUR"), "amortizedCost");
        assert_eq!(Basis::Net.column(" usd "), "netCostInUsd");
        assert_eq!(Basis::Billed.column("USD"), "costInUsd");
        assert_eq!(Basis::Amortized.column("USD"), "amortizedCostInUsd");
        assert_eq!(Basis::Net.column("EUR"), "netCost");
        assert_eq!(Basis::parse("billed"), Some(Basis::Billed));
        assert_eq!(Basis::parse("amortized"), Some(Basis::Amortized));
        assert_eq!(Basis::parse("net"), Some(Basis::Net));
        assert_eq!(Basis::read(Some("net")), Some(Basis::Net));
        assert_eq!(Basis::read(None), None);
        assert_eq!(Basis::Billed.as_str(), "billed");
        assert_eq!(Basis::Amortized.as_str(), "amortized");
        assert_eq!(Basis::Net.as_str(), "net");
        assert_eq!(Basis::parse("gross"), None);
        assert_eq!(json_number(Some(&Value::String("12.5".into()))), 12.5);
        assert_eq!(json_number(Some(&json!(42))), 42.0);
        assert_eq!(json_number(Some(&Value::String("NaN".into()))), 0.0);
        assert_eq!(json_number(None), 0.0);
        assert_eq!(json_text(Some(&json!("abc"))), "abc");
        assert_eq!(json_text(Some(&Value::Null)), "");
        assert_eq!(json_text(Some(&json!(7))), "7");
        let cs = CostSum {
            keys: BTreeMap::from([("service".into(), "EC2".into())]),
            day: None,
            value: 1.0,
        };
        assert_eq!(cs.key("service"), "EC2");
        assert_eq!(cs.key("missing"), "");
    }
}
