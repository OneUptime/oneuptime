//! The one statement a data check runs, built on the server for the engine its store is read
//! with (Node's `Common/Server/Utils/DataObservability/DataCheckSql.ts` at `9d77202ce4e`).
//!
//! Every check is a single aggregate over one table - grouped by a column when it has a
//! segment - so only numbers leave the database, never a row. Names are quoted the engine's way
//! (a name is data, never SQL); values a check compares with are bound parameters. Custom SQL is
//! the person's own read, wrapped so that it can only be read from, in a read-only transaction
//! with a statement timeout. For PostgreSQL and MySQL the statements are exactly those the
//! Database Agent builds ([`ou_database_agent::statements`]).

use crate::data_observability::check_rules::check_custom_sql_for_dialect;
use crate::data_observability::mongo_checks::{
    build_mongo_check_statement, build_mongo_latest_statement,
};
use ou_database_agent::check_types::{
    is_query_check_type, is_sampleable_check_type, AVERAGE, CUSTOM_SQL, DISTINCT_COUNT,
    DUPLICATE_PERCENT, FAILING_ROWS, FAILING_ROW_CHECK_TYPES, FORMAT_MISMATCH_PERCENT,
    INVALID_PERCENT, MAXIMUM, MAX_ACCEPTED_VALUES, MAX_FAILING_ROWS, MAX_SEGMENTS_PER_CHECK,
    MINIMUM, NULL_PERCENT, ORPHAN_COUNT, ROW_COUNT, SUM,
};
use ou_database_agent::js::{utf16_len, utf16_prefix};
use ou_database_agent::statements::{js_number_text, SqlReadOnlyDialect};
use ou_db_ch::pattern_for_clickhouse;

/// The longest pattern a check matches.
const MAX_PATTERN_LENGTH: usize = 500;
/// The longest accepted value a check compares with.
const MAX_ACCEPTED_VALUE_LENGTH: usize = 500;

/// Why Dataverse checks cannot use a regular expression.
pub const DATAVERSE_NO_REGEX_MESSAGE: &str = "Dataverse's SQL has no regular expressions: use an Invalid Percent check, or Custom SQL with LIKE.";

/// A check as the server's builder reads it: its table as the catalog has it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DataCheckTarget {
    /// Its type.
    pub check_type: String,
    /// The table's schema: `""` where the engine has none.
    pub schema_name: String,
    /// The table.
    pub table_name: String,
    /// The column it reads.
    pub column_name: Option<String>,
    /// The column it reads one value per.
    pub segment_column: Option<String>,
    /// An Invalid Percent check's accepted values.
    pub accepted_values: Option<Vec<String>>,
    /// A Format Mismatch Percent check's pattern.
    pub pattern: Option<String>,
    /// An Orphan Count check's reference schema.
    pub reference_schema_name: Option<String>,
    /// An Orphan Count check's reference table.
    pub reference_table_name: Option<String>,
    /// An Orphan Count check's reference column.
    pub reference_column_name: Option<String>,
    /// A Custom SQL or Failing Rows check's query.
    pub custom_sql: Option<String>,
    /// Read this percent of the rows instead of all of them.
    pub sample_percent: Option<f64>,
}

/// One statement a check runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataCheckStatement {
    /// The SQL.
    pub sql: String,
    /// Its parameters, in order, for the engine's placeholders.
    pub params: Vec<String>,
    /// Whether it reads one row per segment.
    pub is_segmented: bool,
}

fn refuse<T>(message: impl Into<String>) -> Result<T, String> {
    Err(message.into())
}

fn non_empty(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|v| !v.is_empty())
}

/// `quoteIdentifier`: a name as the engine quotes one.
pub fn quote_identifier(engine: &str, name: &str) -> Result<String, String> {
    if name.is_empty() || utf16_len(name) > 240 || name.contains('\0') {
        return refuse(format!(
            "\"{}\" is not a name a check can read.",
            utf16_prefix(name, 50)
        ));
    }
    Ok(match engine {
        "mysql" | "databricks" => format!("`{}`", name.replace('`', "``")),
        "bigquery" | "clickhouse" => {
            let mut escaped = String::with_capacity(name.len());
            for c in name.chars() {
                if c == '`' || c == '\\' {
                    escaped.push('\\');
                }
                escaped.push(c);
            }
            format!("`{escaped}`")
        }
        "sqlserver" | "dataverse" => format!("[{}]", name.replace(']', "]]")),
        _ => format!("\"{}\"", name.replace('"', "\"\"")),
    })
}

/// `tableReference`: MySQL's schema is its database; the session's database is the store's.
pub fn table_reference(
    engine: &str,
    schema_name: &str,
    table_name: &str,
) -> Result<String, String> {
    if schema_name.is_empty() {
        quote_identifier(engine, table_name)
    } else {
        Ok(format!(
            "{}.{}",
            quote_identifier(engine, schema_name)?,
            quote_identifier(engine, table_name)?
        ))
    }
}

/// A table's alias: Oracle takes no AS before one.
fn alias_of(engine: &str, name: &str) -> String {
    if engine == "oracle" {
        format!(" {name}")
    } else {
        format!(" AS {name}")
    }
}

fn value_alias(engine: &str) -> &'static str {
    if engine == "oracle" {
        "\"value\""
    } else {
        "value"
    }
}

fn placeholder(engine: &str, index: usize) -> String {
    match engine {
        "mysql" | "snowflake" | "bigquery" | "athena" => "?".to_string(),
        "sqlserver" => format!("@p{}", index - 1),
        "clickhouse" => format!("{{p{index}:String}}"),
        "databricks" => format!(":p{index}"),
        "oracle" => format!(":{index}"),
        _ => format!("${index}"),
    }
}

fn as_text(engine: &str, expression: &str) -> String {
    match engine {
        "mysql" => format!("CAST({expression} AS CHAR)"),
        "sqlserver" => format!("CAST({expression} AS NVARCHAR(4000))"),
        "bigquery" | "databricks" => format!("CAST({expression} AS STRING)"),
        "athena" => format!("CAST({expression} AS VARCHAR)"),
        "oracle" => format!("CAST({expression} AS VARCHAR2(4000))"),
        "clickhouse" => format!("toString({expression})"),
        _ => format!("CAST({expression} AS TEXT)"),
    }
}

fn as_number(engine: &str, expression: &str) -> String {
    match engine {
        "mysql" => format!("({expression}) + 0"),
        "sqlserver" => format!("CAST({expression} AS FLOAT)"),
        "bigquery" => format!("CAST({expression} AS FLOAT64)"),
        "databricks" | "athena" => format!("CAST({expression} AS DOUBLE)"),
        "oracle" => format!("CAST({expression} AS BINARY_DOUBLE)"),
        "clickhouse" => format!("toFloat64({expression})"),
        _ => format!("CAST({expression} AS DOUBLE PRECISION)"),
    }
}

fn require_column(target: &DataCheckTarget) -> Result<&str, String> {
    non_empty(&target.column_name)
        .ok_or_else(|| format!("A {} check needs a column.", target.check_type))
}

/// The rows an Invalid Percent or a Format Mismatch Percent check counts.
fn violation(
    engine: &str,
    target: &DataCheckTarget,
    params: &mut Vec<String>,
) -> Result<String, String> {
    let column = quote_identifier(engine, require_column(target)?)?;
    if target.check_type == INVALID_PERCENT {
        let values: Vec<&String> = target
            .accepted_values
            .iter()
            .flatten()
            .take(MAX_ACCEPTED_VALUES)
            .collect();
        if values.is_empty() {
            return refuse("An Invalid Percent check needs at least one accepted value.");
        }
        let placeholders: Vec<String> = values
            .into_iter()
            .map(|value| {
                params.push(utf16_prefix(value, MAX_ACCEPTED_VALUE_LENGTH).to_string());
                placeholder(engine, params.len())
            })
            .collect();
        return Ok(format!(
            "{column} IS NOT NULL AND {} NOT IN ({})",
            as_text(engine, &column),
            placeholders.join(", ")
        ));
    }
    let pattern = utf16_prefix(
        target.pattern.as_deref().unwrap_or_default(),
        MAX_PATTERN_LENGTH,
    );
    if pattern.is_empty() {
        return refuse("A Format Mismatch Percent check needs a pattern.");
    }
    if engine == "sqlserver" {
        return refuse("SQL Server has no regular expressions: use an Invalid Percent check, or Custom SQL with LIKE.");
    }
    params.push(match engine {
        "clickhouse" => pattern_for_clickhouse(pattern).into_owned(),
        _ => pattern.to_string(),
    });
    let text = as_text(engine, &column);
    let at = placeholder(engine, params.len());
    let mismatch = match engine {
        "mysql" => format!("{text} NOT REGEXP {at}"),
        // REGEXP_LIKE matches the whole value; the others search it.
        "snowflake" => format!("REGEXP_INSTR({text}, {at}) = 0"),
        "bigquery" => format!("NOT REGEXP_CONTAINS({text}, {at})"),
        "clickhouse" => format!("NOT match({text}, {at})"),
        "databricks" => format!("NOT ({text} RLIKE {at})"),
        "athena" => format!("NOT regexp_like({text}, {at})"),
        "oracle" => format!("NOT REGEXP_LIKE({text}, {at})"),
        _ => format!("{text} !~ {at}"),
    };
    Ok(format!("{column} IS NOT NULL AND {mismatch}"))
}

struct Sample {
    from: String,
    where_clause: Option<String>,
}

/// Reading a share of a table's rows, the engine's own way.
fn sample_of(engine: &str, table: &str, percent: Option<f64>) -> Sample {
    let Some(percent) = percent.filter(|p| *p > 0.0 && *p < 100.0) else {
        return Sample {
            from: table.to_string(),
            where_clause: None,
        };
    };
    let text = js_number_text(percent);
    let from = |sample: String| Sample {
        from: format!("{table} {sample}"),
        where_clause: None,
    };
    match engine {
        "postgresql" => from(format!("TABLESAMPLE SYSTEM ({text})")),
        "sqlserver" | "databricks" => from(format!("TABLESAMPLE ({text} PERCENT)")),
        "oracle" => from(format!("SAMPLE ({text})")),
        "snowflake" => from(format!("SAMPLE BERNOULLI ({text})")),
        "bigquery" => from(format!("TABLESAMPLE SYSTEM ({text} PERCENT)")),
        "athena" => from(format!("TABLESAMPLE BERNOULLI ({text})")),
        "mysql" => Sample {
            from: table.to_string(),
            where_clause: Some(format!("RAND() < {}", js_number_text(percent / 100.0))),
        },
        "clickhouse" => Sample {
            from: table.to_string(),
            where_clause: Some(format!(
                "rand() % 10000 < {}",
                js_number_text((percent * 100.0).round())
            )),
        },
        _ => Sample {
            from: table.to_string(),
            where_clause: Some(format!("RANDOM() < {}", js_number_text(percent / 100.0))),
        },
    }
}

/// A value of the check's own: one aggregate over the table's rows.
fn value_expression(
    engine: &str,
    target: &DataCheckTarget,
    params: &mut Vec<String>,
) -> Result<String, String> {
    if target.check_type == ROW_COUNT {
        return Ok("COUNT(*)".to_string());
    }
    let column = quote_identifier(engine, require_column(target)?)?;
    Ok(match target.check_type.as_str() {
        NULL_PERCENT => format!(
            "100.0 * SUM(CASE WHEN {column} IS NULL THEN 1 ELSE 0 END) / NULLIF(COUNT(*), 0)"
        ),
        DUPLICATE_PERCENT => format!(
            "100.0 * (COUNT({column}) - COUNT(DISTINCT {column})) / NULLIF(COUNT({column}), 0)"
        ),
        DISTINCT_COUNT => format!("COUNT(DISTINCT {column})"),
        MINIMUM => as_number(engine, &format!("MIN({column})")),
        MAXIMUM => as_number(engine, &format!("MAX({column})")),
        AVERAGE => format!("AVG({})", as_number(engine, &column)),
        SUM => format!("COALESCE(SUM({}), 0)", as_number(engine, &column)),
        INVALID_PERCENT | FORMAT_MISMATCH_PERCENT => format!(
            "100.0 * SUM(CASE WHEN {} THEN 1 ELSE 0 END) / NULLIF(COUNT({column}), 0)",
            violation(engine, target, params)?
        ),
        other => return refuse(format!("{other} is not a check on one column.")),
    })
}

/// The rows of an Orphan Count check: a value with no row to refer to.
fn orphans_of(
    engine: &str,
    target: &DataCheckTarget,
    table: &str,
) -> Result<(String, String), String> {
    let column = quote_identifier(engine, require_column(target)?)?;
    let (Some(reference_table), Some(reference_column)) = (
        non_empty(&target.reference_table_name),
        non_empty(&target.reference_column_name),
    ) else {
        return refuse("An Orphan Count check needs the table and column it refers to.");
    };
    let reference = table_reference(
        engine,
        target.reference_schema_name.as_deref().unwrap_or_default(),
        reference_table,
    )?;
    let reference_column = quote_identifier(engine, reference_column)?;
    // ClickHouse fills a LEFT JOIN's missing side with default values, not NULL.
    Ok(if engine == "clickhouse" {
        (
            format!("{table} AS checked"),
            format!("checked.{column} IS NOT NULL AND checked.{column} NOT IN (SELECT {reference_column} FROM {reference})"),
        )
    } else {
        (
            format!(
                "{table}{} LEFT JOIN {reference}{} ON checked.{column} = referenced.{reference_column}",
                alias_of(engine, "checked"),
                alias_of(engine, "referenced")
            ),
            format!("checked.{column} IS NOT NULL AND referenced.{reference_column} IS NULL"),
        )
    })
}

fn with_segments(
    engine: &str,
    value: &str,
    from: &str,
    where_clause: Option<&str>,
    segment: &str,
) -> String {
    let where_text = where_clause
        .map(|w| format!(" WHERE {w}"))
        .unwrap_or_default();
    let segment_text = as_text(engine, segment);
    match engine {
        "sqlserver" => format!("SELECT TOP {MAX_SEGMENTS_PER_CHECK} {segment_text} AS segment, {value} AS value FROM {from}{where_text} GROUP BY {segment} ORDER BY COUNT(*) DESC"),
        "oracle" => format!("SELECT {segment_text} AS \"segment\", {value} AS \"value\" FROM {from}{where_text} GROUP BY {segment} ORDER BY COUNT(*) DESC FETCH FIRST {MAX_SEGMENTS_PER_CHECK} ROWS ONLY"),
        _ => format!("SELECT {segment_text} AS segment, {value} AS value FROM {from}{where_text} GROUP BY {segment} ORDER BY COUNT(*) DESC LIMIT {MAX_SEGMENTS_PER_CHECK}"),
    }
}

/// `STARTS_WITH_WITH`: a query that starts with a common table expression.
pub(crate) fn starts_with_with(sql: &str) -> bool {
    let trimmed = sql.trim_start_matches(ou_database_agent::js::is_js_white_space);
    let word: String = trimmed
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    word.eq_ignore_ascii_case("with")
}

/// Dataverse's SQL endpoint reads a subset of SQL Server's dialect: a check there is written as
/// SQL Server's, with what the endpoint lacks refused.
fn for_dataverse(target: &DataCheckTarget) -> Result<DataCheckTarget, String> {
    if target.check_type == FORMAT_MISMATCH_PERCENT {
        return refuse(DATAVERSE_NO_REGEX_MESSAGE);
    }
    if is_query_check_type(&target.check_type)
        && starts_with_with(target.custom_sql.as_deref().unwrap_or_default())
    {
        return refuse(crate::data_observability::check_rules::DATAVERSE_NO_WITH_MESSAGE);
    }
    Ok(DataCheckTarget {
        sample_percent: None,
        ..target.clone()
    })
}

fn custom_query(engine: &str, target: &DataCheckTarget) -> Result<String, String> {
    check_custom_sql_for_dialect(
        target.custom_sql.as_deref().unwrap_or_default(),
        SqlReadOnlyDialect::from_engine(engine),
    )
    .map(str::to_string)
}

/// `buildDataCheckStatement`: the one statement a check runs on `engine`.
pub fn build_data_check_statement(
    engine: &str,
    target: &DataCheckTarget,
) -> Result<DataCheckStatement, String> {
    if engine == "mongodb" {
        return build_mongo_check_statement(target);
    }
    if engine == "dataverse" {
        return build_data_check_statement("sqlserver", &for_dataverse(target)?);
    }
    let mut params = Vec::new();
    let table = table_reference(engine, &target.schema_name, &target.table_name)?;
    let segment = match non_empty(&target.segment_column) {
        Some(column) => Some(quote_identifier(engine, column)?),
        None => None,
    };
    if target.check_type == FAILING_ROWS {
        return Ok(DataCheckStatement {
            sql: format!(
                "SELECT COUNT(*) AS {} FROM (\n{}\n){}",
                value_alias(engine),
                custom_query(engine, target)?,
                alias_of(engine, "oneuptime_check")
            ),
            params,
            is_segmented: false,
        });
    }
    if target.check_type == CUSTOM_SQL {
        let sql = custom_query(engine, target)?;
        let limited = match engine {
            "sqlserver" => {
                format!("SELECT TOP {MAX_SEGMENTS_PER_CHECK} * FROM (\n{sql}\n) AS oneuptime_check")
            }
            "oracle" => format!(
                "SELECT * FROM (\n{sql}\n) oneuptime_check FETCH FIRST {MAX_SEGMENTS_PER_CHECK} ROWS ONLY"
            ),
            _ => format!(
                "SELECT * FROM (\n{sql}\n) AS oneuptime_check LIMIT {MAX_SEGMENTS_PER_CHECK}"
            ),
        };
        return Ok(DataCheckStatement {
            sql: limited,
            params,
            is_segmented: non_empty(&target.segment_column).is_some(),
        });
    }
    if target.check_type == ORPHAN_COUNT {
        let (from, where_clause) = orphans_of(engine, target, &table)?;
        if let Some(segment) = segment {
            return Ok(DataCheckStatement {
                sql: with_segments(
                    engine,
                    "COUNT(*)",
                    &from,
                    Some(&where_clause),
                    &format!("checked.{segment}"),
                ),
                params,
                is_segmented: true,
            });
        }
        return Ok(DataCheckStatement {
            sql: format!(
                "SELECT COUNT(*) AS {} FROM {from} WHERE {where_clause}",
                value_alias(engine)
            ),
            params,
            is_segmented: false,
        });
    }
    let value = value_expression(engine, target, &mut params)?;
    let sample = sample_of(
        engine,
        &table,
        if is_sampleable_check_type(&target.check_type) {
            target.sample_percent
        } else {
            None
        },
    );
    if let Some(segment) = segment {
        return Ok(DataCheckStatement {
            sql: with_segments(
                engine,
                &value,
                &sample.from,
                sample.where_clause.as_deref(),
                &segment,
            ),
            params,
            is_segmented: true,
        });
    }
    let where_text = sample
        .where_clause
        .map(|w| format!(" WHERE {w}"))
        .unwrap_or_default();
    Ok(DataCheckStatement {
        sql: format!(
            "SELECT {value} AS {} FROM {}{where_text}",
            value_alias(engine),
            sample.from
        ),
        params,
        is_segmented: false,
    })
}

fn limited(engine: &str, select: &str, from: &str, where_clause: Option<&str>) -> String {
    let where_text = where_clause
        .map(|w| format!(" WHERE {w}"))
        .unwrap_or_default();
    match engine {
        "sqlserver" => format!("SELECT TOP {MAX_FAILING_ROWS} {select} FROM {from}{where_text}"),
        "oracle" => format!(
            "SELECT {select} FROM {from}{where_text} FETCH FIRST {MAX_FAILING_ROWS} ROWS ONLY"
        ),
        _ => format!("SELECT {select} FROM {from}{where_text} LIMIT {MAX_FAILING_ROWS}"),
    }
}

/// `buildDataCheckSampleStatement`: a few of the rows a check found failing, for a project that
/// chose to keep them; none on MongoDB, or for a check whose failing rows cannot be named.
pub fn build_data_check_sample_statement(
    engine: &str,
    target: &DataCheckTarget,
) -> Result<Option<(String, Vec<String>)>, String> {
    if engine == "mongodb" || !FAILING_ROW_CHECK_TYPES.contains(&target.check_type.as_str()) {
        return Ok(None);
    }
    if engine == "dataverse" {
        return build_data_check_sample_statement("sqlserver", &for_dataverse(target)?);
    }
    let mut params = Vec::new();
    if target.check_type == FAILING_ROWS {
        return Ok(Some((
            limited(
                engine,
                "*",
                &format!(
                    "(\n{}\n){}",
                    custom_query(engine, target)?,
                    alias_of(engine, "oneuptime_check")
                ),
                None,
            ),
            params,
        )));
    }
    let table = table_reference(engine, &target.schema_name, &target.table_name)?;
    let column = quote_identifier(engine, require_column(target)?)?;
    // The column may be of any type, and a driver that is answered in binary reads a few. MySQL
    // answers in text as long as no value is bound.
    let as_named_text = |value: &str| format!("{} AS {column}", as_text(engine, value));
    if target.check_type == ORPHAN_COUNT {
        let (from, where_clause) = orphans_of(engine, target, &table)?;
        let checked = format!("checked.{column}");
        let shown = match engine {
            "postgresql" | "redshift" => as_named_text(&checked),
            _ => checked,
        };
        return Ok(Some((
            limited(engine, &shown, &from, Some(&where_clause)),
            params,
        )));
    }
    let where_clause = violation(engine, target, &mut params)?;
    let shown = match engine {
        "postgresql" | "redshift" | "mysql" => as_named_text(&column),
        _ => column.clone(),
    };
    Ok(Some((
        limited(engine, &shown, &table, Some(&where_clause)),
        params,
    )))
}

/// `buildFreshnessStatement`: the newest value of a table's freshness column.
pub fn build_freshness_statement(
    engine: &str,
    schema_name: &str,
    table_name: &str,
    column_name: &str,
) -> Result<String, String> {
    if engine == "mongodb" {
        return build_mongo_latest_statement(schema_name, table_name, column_name);
    }
    let engine = if engine == "dataverse" {
        "sqlserver"
    } else {
        engine
    };
    Ok(format!(
        "SELECT MAX({}) AS {} FROM {}",
        quote_identifier(engine, column_name)?,
        value_alias(engine),
        table_reference(engine, schema_name, table_name)?
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_database_agent::statements::build_check_statement;
    use ou_database_agent::work::{DatabaseAgentCheck, DatabaseAgentEngine};

    fn target(check_type: &str) -> DataCheckTarget {
        DataCheckTarget {
            check_type: check_type.to_string(),
            schema_name: "public".to_string(),
            table_name: "orders".to_string(),
            column_name: Some("status".to_string()),
            accepted_values: Some(vec!["paid".to_string()]),
            pattern: Some("^[a-z]+$".to_string()),
            reference_schema_name: Some("public".to_string()),
            reference_table_name: Some("customers".to_string()),
            reference_column_name: Some("id".to_string()),
            custom_sql: Some("SELECT count(*) FROM orders".to_string()),
            sample_percent: Some(10.0),
            ..DataCheckTarget::default()
        }
    }

    fn as_agent_check(target: &DataCheckTarget) -> DatabaseAgentCheck {
        DatabaseAgentCheck {
            check_id: "0b6b4fd3-4d3f-4f2e-9f43-6a1e2f3b4c5d".to_string(),
            check_type: target.check_type.clone(),
            schema_name: target.schema_name.clone(),
            table_name: target.table_name.clone(),
            column_name: target.column_name.clone(),
            segment_column: target.segment_column.clone(),
            accepted_values: target.accepted_values.clone(),
            pattern: target.pattern.clone(),
            reference_schema_name: target.reference_schema_name.clone(),
            reference_table_name: target.reference_table_name.clone(),
            reference_column_name: target.reference_column_name.clone(),
            custom_sql: target.custom_sql.clone(),
            sample_percent: target.sample_percent,
        }
    }

    /// `DatabaseAgentStatementsParity`: the server builds, for PostgreSQL and MySQL, exactly the
    /// statements a Database Agent builds.
    #[test]
    fn the_server_builds_what_the_database_agent_builds() -> Result<(), String> {
        for (engine, agent_engine) in [
            ("postgresql", DatabaseAgentEngine::Postgresql),
            ("mysql", DatabaseAgentEngine::Mysql),
        ] {
            for check_type in ou_database_agent::check_types::ALL_DATA_CHECK_TYPES {
                if check_type == "dbt Test" {
                    continue;
                }
                for segment in [None, Some("region".to_string())] {
                    let mut target = target(check_type);
                    target.segment_column = segment;
                    let server = build_data_check_statement(engine, &target)?;
                    let agent = build_check_statement(agent_engine, &as_agent_check(&target), true)
                        .map_err(|e| e.0)?;
                    assert_eq!(server.sql, agent.sql, "{engine} {check_type}");
                    assert_eq!(server.params, agent.params, "{engine} {check_type}");
                    assert_eq!(server.is_segmented, agent.is_segmented);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn each_engine_reads_a_check_its_own_way() -> Result<(), String> {
        assert_eq!(
            build_data_check_statement("clickhouse", &target(FORMAT_MISMATCH_PERCENT))?.sql,
            "SELECT 100.0 * SUM(CASE WHEN `status` IS NOT NULL AND NOT match(toString(`status`), {p1:String}) THEN 1 ELSE 0 END) / NULLIF(COUNT(`status`), 0) AS value FROM `public`.`orders` WHERE rand() % 10000 < 1000"
        );
        assert_eq!(
            build_data_check_statement("sqlserver", &target(FORMAT_MISMATCH_PERCENT)),
            Err("SQL Server has no regular expressions: use an Invalid Percent check, or Custom SQL with LIKE.".to_string())
        );
        assert_eq!(
            build_data_check_statement("redshift", &target(AVERAGE))?.sql,
            "SELECT AVG(CAST(\"status\" AS DOUBLE PRECISION)) AS value FROM \"public\".\"orders\" WHERE RANDOM() < 0.1"
        );
        assert_eq!(
            build_data_check_statement("oracle", &target(ROW_COUNT))?.sql,
            "SELECT COUNT(*) AS \"value\" FROM \"public\".\"orders\""
        );
        assert_eq!(
            build_data_check_statement("clickhouse", &target(ORPHAN_COUNT))?.sql,
            "SELECT COUNT(*) AS value FROM `public`.`orders` AS checked WHERE checked.`status` IS NOT NULL AND checked.`status` NOT IN (SELECT `id` FROM `public`.`customers`)"
        );
        assert_eq!(
            build_data_check_sample_statement("postgresql", &target(INVALID_PERCENT))?,
            Some((
                "SELECT CAST(\"status\" AS TEXT) AS \"status\" FROM \"public\".\"orders\" WHERE \"status\" IS NOT NULL AND CAST(\"status\" AS TEXT) NOT IN ($1) LIMIT 20".to_string(),
                vec!["paid".to_string()]
            ))
        );
        let sample_sql = |engine: &str, check_type: &str| {
            let sample = build_data_check_sample_statement(engine, &target(check_type))?;
            Ok::<_, String>(sample.map(|(sql, _)| sql).unwrap_or_default())
        };
        assert!(sample_sql("mysql", FORMAT_MISMATCH_PERCENT)?
            .starts_with("SELECT CAST(`status` AS CHAR) AS `status` FROM `public`.`orders`"));
        assert!(sample_sql("snowflake", INVALID_PERCENT)?.starts_with("SELECT \"status\" FROM"));
        assert!(sample_sql("redshift", ORPHAN_COUNT)?
            .starts_with("SELECT CAST(checked.\"status\" AS TEXT) AS \"status\" FROM"));
        assert!(sample_sql("mysql", ORPHAN_COUNT)?.starts_with("SELECT checked.`status` FROM"));
        assert_eq!(
            build_data_check_sample_statement("postgresql", &target(ROW_COUNT))?,
            None
        );
        assert_eq!(
            build_freshness_statement("mysql", "", "orders", "updated_at")?,
            "SELECT MAX(`updated_at`) AS value FROM `orders`"
        );
        // Trailing `--` comment cannot comment out `) AS oneuptime_check` in wrapped subqueries.
        let mut with_comment = target(FAILING_ROWS);
        with_comment.custom_sql = Some("SELECT id FROM orders -- trailing comment".to_string());
        assert_eq!(
            build_data_check_statement("postgresql", &with_comment)?.sql,
            "SELECT COUNT(*) AS value FROM (\nSELECT id FROM orders -- trailing comment\n) AS oneuptime_check"
        );
        assert_eq!(
            build_data_check_sample_statement("sqlserver", &with_comment)?,
            Some((
                "SELECT TOP 20 * FROM (\nSELECT id FROM orders -- trailing comment\n) AS oneuptime_check".to_string(),
                Vec::new()
            ))
        );
        // Subquery breakout via unbalanced `)` is refused by every engine.
        let mut breakout = target(CUSTOM_SQL);
        breakout.custom_sql = Some("SELECT 1) AS x UNION ALL SELECT 2 -- ".to_string());
        assert!(build_data_check_statement("postgresql", &breakout).is_err());
        Ok(())
    }

    #[test]
    fn covers_every_engine_dialect_sampling_segments_samples_and_refusals() -> Result<(), String> {
        // Identifier validation & escaping across engines.
        assert!(quote_identifier("postgresql", "").is_err());
        assert!(quote_identifier("postgresql", "bad\0name").is_err());
        assert!(quote_identifier("postgresql", &"a".repeat(241)).is_err());
        assert_eq!(quote_identifier("bigquery", "a`b\\c")?, "`a\\`b\\\\c`");
        assert_eq!(quote_identifier("sqlserver", "a]b")?, "[a]]b]");

        // Check every SQL dialect for format mismatch, invalid percent, numeric casts, sampling, segments, and orphans.
        for engine in [
            "sqlserver",
            "bigquery",
            "databricks",
            "athena",
            "oracle",
            "snowflake",
            "clickhouse",
        ] {
            let mut sum_target = target(SUM);
            sum_target.segment_column = Some("region".to_string());
            let built = build_data_check_statement(engine, &sum_target)?;
            assert!(built.is_segmented, "engine={engine}");

            let inv = build_data_check_statement(engine, &target(INVALID_PERCENT))?;
            assert_eq!(inv.params, vec!["paid".to_string()]);

            let orphan = build_data_check_statement(engine, &target(ORPHAN_COUNT))?;
            assert!(orphan.sql.contains("checked"), "engine={engine}");

            let orphan_sample = build_data_check_sample_statement(engine, &target(ORPHAN_COUNT))?;
            assert!(orphan_sample.is_some(), "engine={engine}");

            let custom = build_data_check_statement(engine, &target(CUSTOM_SQL))?;
            assert!(custom.sql.contains("oneuptime_check"), "engine={engine}");

            if engine != "sqlserver" {
                let fmt_check =
                    build_data_check_statement(engine, &target(FORMAT_MISMATCH_PERCENT))?;
                assert_eq!(fmt_check.params, vec!["^[a-z]+$".to_string()]);

                // ClickHouse alone is asked such a pattern in a form of its own.
                let mut accented = target(FORMAT_MISMATCH_PERCENT);
                accented.pattern = Some("^caf\u{e9}?$".to_string());
                let asked = if engine == "clickhouse" {
                    "[^\\s\\S]|^caf\u{e9}?$"
                } else {
                    "^caf\u{e9}?$"
                };
                let accented = build_data_check_statement(engine, &accented)?;
                assert_eq!(accented.params, [asked], "engine={engine}");
            }
        }

        // Dataverse delegates to SQL Server, strips sampling, and rejects regex and CTEs.
        assert!(build_data_check_statement("dataverse", &target(FORMAT_MISMATCH_PERCENT)).is_err());
        let mut cte = target(CUSTOM_SQL);
        cte.custom_sql = Some("WITH cte AS (SELECT 1) SELECT * FROM cte".to_string());
        assert!(build_data_check_statement("dataverse", &cte).is_err());
        let dv_row = build_data_check_statement("dataverse", &target(ROW_COUNT))?;
        assert!(!dv_row.sql.contains("TABLESAMPLE"));
        assert!(
            build_data_check_sample_statement("dataverse", &target(INVALID_PERCENT))?.is_some()
        );
        assert_eq!(
            build_freshness_statement("dataverse", "dbo", "account", "modifiedon")?,
            "SELECT MAX([modifiedon]) AS value FROM [dbo].[account]"
        );

        // Refusals for missing column, accepted values, pattern, reference table, unknown check type.
        let mut missing_col = target(NULL_PERCENT);
        missing_col.column_name = None;
        assert!(build_data_check_statement("postgresql", &missing_col).is_err());

        let mut no_vals = target(INVALID_PERCENT);
        no_vals.accepted_values = Some(Vec::new());
        assert!(build_data_check_statement("postgresql", &no_vals).is_err());

        let mut no_pat = target(FORMAT_MISMATCH_PERCENT);
        no_pat.pattern = Some(String::new());
        assert!(build_data_check_statement("postgresql", &no_pat).is_err());

        let mut no_ref = target(ORPHAN_COUNT);
        no_ref.reference_table_name = None;
        assert!(build_data_check_statement("postgresql", &no_ref).is_err());

        assert!(build_data_check_statement("postgresql", &target("Unknown Check")).is_err());

        // MongoDB sample returns None and freshness builds JSON pipeline.
        assert_eq!(
            build_data_check_sample_statement("mongodb", &target(INVALID_PERCENT))?,
            None
        );
        assert!(
            build_freshness_statement("mongodb", "shop", "orders", "updated_at")?
                .contains("orders")
        );
        Ok(())
    }
}
