//! `DataSourceService`'s create and update hooks (Node's `DataSourceService.ts` at
//! `9d77202ce4e`): a data source is checked against its type as it is saved, so a broken one
//! fails then, with a clear message, and not at its first query with a connector's error. A
//! type is one OneUptime connects to; one reached over HTTP(S) needs its URL, and a database
//! its host.

use super::common::select;
use crate::data_observability::js::{is_falsy, js_string};
use async_trait::async_trait;
use ou_db_pg::{CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnUpdate, UpdateBy};
use serde_json::Value;

/// Every type a data source may be (`DataSourceTypeUtil.getAllDataSourceTypes`).
pub const DATA_SOURCE_TYPES: [&str; 8] = [
    "Prometheus",
    "PostgreSQL",
    "MySQL",
    "Microsoft SQL Server",
    "ClickHouse",
    "Loki",
    "Elasticsearch",
    "REST API",
];

/// The types reached over HTTP(S) at a base URL (`DataSourceTypeUtil.isHttpBasedType`).
const HTTP_BASED_TYPES: [&str; 4] = ["Prometheus", "Loki", "Elasticsearch", "REST API"];

/// The types reached with a database driver at a host (`DataSourceTypeUtil.isDatabaseType`).
const DATABASE_TYPES: [&str; 4] = ["PostgreSQL", "MySQL", "Microsoft SQL Server", "ClickHouse"];

/// The fields the check reads.
const SHAPE_FIELDS: [&str; 3] = ["dataSourceType", "url", "databaseHost"];

/// `validateDataSourceShape`: a data source of a type OneUptime connects to, with what that
/// type is reached by. One with no type is not checked: an update that touches neither.
fn validate_shape(
    data_source_type: Option<&Value>,
    url: Option<&Value>,
    database_host: Option<&Value>,
) -> Result<(), DbError> {
    let Some(data_source_type) = data_source_type.filter(|value| !is_falsy(value)) else {
        return Ok(());
    };
    let Some(kind) = data_source_type
        .as_str()
        .filter(|kind| DATA_SOURCE_TYPES.contains(kind))
    else {
        return Err(DbError::BadData(format!(
            "Unknown data source type: {}",
            js_string(data_source_type)
        )));
    };
    let missing = |value: Option<&Value>| value.is_none_or(is_falsy);
    if HTTP_BASED_TYPES.contains(&kind) && missing(url) {
        return Err(DbError::BadData(format!(
            "{kind} data sources require a URL."
        )));
    }
    if DATABASE_TYPES.contains(&kind) && missing(database_host) {
        return Err(DbError::BadData(format!(
            "{kind} data sources require a database host."
        )));
    }
    if let Some(raw_url) = url
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|u| !u.is_empty())
    {
        if let Ok(parsed) = url::Url::parse(raw_url) {
            if parsed.fragment().is_some() {
                return Err(DbError::BadData(format!(
                    "{kind} data source URL must not contain a URL fragment (#)."
                )));
            }
            if kind != "REST API" && parsed.query().is_some() {
                return Err(DbError::BadData(format!(
                    "{kind} data source URL must not contain query parameters (?)."
                )));
            }
        }
    }
    if let Some(raw_host) = database_host
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|h| !h.is_empty())
    {
        if raw_host.contains(['/', '?', '#', '@', '\\'])
            || raw_host.chars().any(char::is_whitespace)
        {
            return Err(DbError::BadData(
                "Database host must be a bare hostname or IP address without URL path, query, fragment, or userinfo."
                    .to_string(),
            ));
        }
    }
    Ok(())
}

/// `DataSourceService`'s hooks.
#[derive(Debug, Clone, Copy, Default)]
pub struct DataSourceHooks;

#[async_trait]
impl ModelHooks for DataSourceHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &create_by.data;
        validate_shape(
            data.get("dataSourceType"),
            data.get("url"),
            data.get("databaseHost"),
        )?;
        Ok(OnCreate::new(create_by))
    }

    /// Checked only when the update touches the type, the URL or the host - a field present
    /// counts even when cleared - against each source it writes, the stored row's values
    /// beneath the update's: a type changed without its URL or host is checked on its own
    /// merits.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let touches_shape = SHAPE_FIELDS
            .iter()
            .any(|field| update_by.data.contains_key(*field));
        if !touches_shape {
            return Ok(OnUpdate::new(update_by));
        }
        let existing_rows = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                &mut update_by,
                &select(&["_id", "dataSourceType", "url", "databaseHost"]),
            )
            .await?;
        let data = &update_by.data;
        // A field the update holds wins, even cleared (then it is missing); one it does not
        // hold is the stored row's.
        let field = |existing: &'_ ou_db_pg::PgRow, name: &str| -> Option<Value> {
            if data.contains_key(name) {
                data.get(name).filter(|value| !is_falsy(value)).cloned()
            } else {
                existing.get(name).cloned()
            }
        };
        for existing in &existing_rows {
            let data_source_type = data
                .get("dataSourceType")
                .filter(|value| !is_falsy(value))
                .or_else(|| existing.get("dataSourceType"))
                .cloned();
            validate_shape(
                data_source_type.as_ref(),
                field(existing, "url").as_ref(),
                field(existing, "databaseHost").as_ref(),
            )?;
        }
        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn refusal(result: Result<(), DbError>) -> String {
        match result {
            Err(DbError::BadData(message)) => message,
            other => format!("{other:?}"),
        }
    }

    #[test]
    fn a_source_is_checked_against_its_type() {
        let url = json!("https://prometheus.acme.com");
        let host = json!("db.acme.com");
        assert!(validate_shape(None, None, None).is_ok());
        assert!(validate_shape(Some(&json!("")), None, None).is_ok());
        assert!(validate_shape(Some(&json!(null)), None, None).is_ok());
        assert_eq!(
            refusal(validate_shape(Some(&json!("Graphite")), Some(&url), None)),
            "Unknown data source type: Graphite"
        );
        assert_eq!(
            refusal(validate_shape(Some(&json!(7)), None, None)),
            "Unknown data source type: 7"
        );
        assert_eq!(
            refusal(validate_shape(Some(&json!("Loki")), Some(&json!("")), None)),
            "Loki data sources require a URL."
        );
        assert_eq!(
            refusal(validate_shape(Some(&json!("REST API")), None, Some(&host))),
            "REST API data sources require a URL."
        );
        assert_eq!(
            refusal(validate_shape(
                Some(&json!("Microsoft SQL Server")),
                Some(&url),
                None
            )),
            "Microsoft SQL Server data sources require a database host."
        );
        assert!(validate_shape(Some(&json!("Prometheus")), Some(&url), None).is_ok());
        assert!(validate_shape(Some(&json!("ClickHouse")), None, Some(&host)).is_ok());
    }
}
