//! What the latest ClickHouse schema sync could not do, as OneUptime Health
//! says it (#14998, the Node release's `clickhouseSchemaFindings` and
//! `MigrationStepsHealthUtil`, #12891).
//!
//! The sync only adds: a column whose type differs from the model stays
//! so, a materialized view whose table has aggregate columns of an older
//! type is left out - and the telemetry it fills stops filling - and a view
//! it cannot create is skipped. What the latest sync found is kept in
//! `ClickhouseSchemaSync`, and the Migrations page's answer holds it
//! (`crate::migration_status`). The finding, worth a look, names a sync
//! that stopped first, then its main issue: a view left out, then what an
//! error kept from being done, then a column whose type differs.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use ou_config::setup::InstallKind;
use serde_json::Value;

use crate::health_catalogue::{catalogue, finding, HealthFinding};
use crate::status_health::InstallationHealthLevel;

/// The finding's `InstallationHealthFindingId`.
pub const CLICKHOUSE_SCHEMA_DRIFT: &str = "clickhouse-schema-drift";

/// What the finding says when the sync recorded no error.
const NO_ERROR_RECORDED: &str = "no error was recorded";

/// What a sync could not do (`ClickhouseSchemaIssueKind`), the one that
/// matters most first (`ISSUE_ORDER`).
const ISSUE_ORDER: [&str; 5] = [
    "ViewLeftOut",
    "ViewFailed",
    "ColumnNotAdded",
    "ColumnType",
    "ViewLeftAsItIs",
];

/// One thing a sync could not do (`ClickhouseSchemaIssue`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaIssue {
    /// Its kind, one of [`ISSUE_ORDER`].
    pub kind: String,
    /// The table: a column's, or the one a view fills.
    pub table: String,
    /// The column.
    pub column: Option<String>,
    /// The view.
    pub view: Option<String>,
    /// The telemetry the table holds, as its model names it.
    pub telemetry: Option<String>,
    /// The model's type of the column.
    pub expected_type: Option<String>,
    /// The table's type of the column.
    pub actual_type: Option<String>,
    /// An `AggregateFunction` column: while its type differs, no view that
    /// fills its table can be created.
    pub is_aggregate: bool,
    /// Why the sync could not do it.
    pub reason: Option<String>,
}

/// The latest sync (`ClickhouseSchemaSyncSnapshot`), with how many data
/// migrations of the running release are left: one of them may change what
/// the sync cannot (`InstallationHealthClickhouseSchema`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClickhouseSchema {
    /// The release whose models the sync compared the schema with.
    pub app_version: String,
    /// Whether it got through (`Done`) or an error stopped it (`Failed`).
    pub is_failed: bool,
    /// Why a sync that failed stopped.
    pub error_message: Option<String>,
    /// What it could not do.
    pub issues: Vec<SchemaIssue>,
    /// When it finished.
    pub synced_at: DateTime<Utc>,
    /// The data migrations of the running release left to run.
    pub pending_data_migrations: u64,
}

/// A text an answer holds, trimmed, or nothing (`textOf`).
fn text_of(value: Option<&Value>) -> Option<String> {
    let text = ou_config::js::trim(value?.as_str()?);
    (!text.is_empty()).then(|| text.to_string())
}

/// One issue, read strictly: one without its kind or table is none (`readIssue`).
fn read_issue(value: &Value) -> Option<SchemaIssue> {
    let object = value.as_object()?;
    let kind = object
        .get("kind")
        .and_then(Value::as_str)
        .filter(|kind| ISSUE_ORDER.contains(kind))?;
    Some(SchemaIssue {
        kind: kind.to_string(),
        table: text_of(object.get("table"))?,
        column: text_of(object.get("column")),
        view: text_of(object.get("view")),
        telemetry: text_of(object.get("telemetry")),
        expected_type: text_of(object.get("expectedType")),
        actual_type: text_of(object.get("actualType")),
        is_aggregate: object.get("isAggregate") == Some(&Value::Bool(true)),
        reason: text_of(object.get("reason")),
    })
}

impl ClickhouseSchema {
    /// The latest sync as the Migrations page's answer has it, with
    /// `pending_data_migrations` left; `None` when there is none, or it does
    /// not read (`readClickhouseSchema`).
    pub fn read(value: &Value, pending_data_migrations: u64) -> Option<Self> {
        let object = value.as_object()?;
        let app_version = text_of(object.get("appVersion"))?;
        let is_failed = match object.get("status").and_then(Value::as_str)? {
            "Done" => false,
            "Failed" => true,
            _ => return None,
        };
        let synced_at = object
            .get("syncedAt")
            .and_then(Value::as_str)
            .and_then(|at| DateTime::parse_from_rfc3339(at.trim()).ok())?
            .with_timezone(&Utc);
        let issues = object
            .get("issues")
            .and_then(Value::as_array)
            .map(|issues| issues.iter().filter_map(read_issue).collect())
            .unwrap_or_default();
        Some(Self {
            app_version,
            is_failed,
            error_message: text_of(object.get("errorMessage")),
            issues,
            synced_at,
            pending_data_migrations,
        })
    }

    /// The issue a finding names: of the kind that matters most, its first
    /// aggregate column's, else its first (`getMainIssue`).
    pub fn main_issue(&self) -> Option<&SchemaIssue> {
        ISSUE_ORDER.iter().find_map(|kind| {
            let mut of_kind = self.issues.iter().filter(|issue| issue.kind == *kind);
            let first = of_kind.clone().next()?;
            Some(of_kind.find(|issue| issue.is_aggregate).unwrap_or(first))
        })
    }
}

/// What a finding of the latest sync says (`ClickhouseSchemaSentence`): the
/// catalogue's words or fix where `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SchemaSentence {
    words: Option<String>,
    fix: Option<String>,
    values: BTreeMap<String, String>,
    time: Option<DateTime<Utc>>,
}

/// What a finding of the latest sync says, or `None` when it found nothing
/// and got through (`describeClickhouseSchema`). The fix of an error is the
/// install's own.
fn describe(schema: &ClickhouseSchema, install_kind: InstallKind) -> Option<SchemaSentence> {
    let catalogue = catalogue();
    let fix_of_issue = (schema.pending_data_migrations > 0).then(|| {
        catalogue
            .word("clickhouseSchemaFix.dataMigrationsLeft")
            .to_string()
    });
    let fix_of_error = catalogue.install_words("clickhouseSchemaErrorFix", install_kind);
    let word = |key: &str| Some(catalogue.word(key).to_string());

    if schema.is_failed {
        return Some(SchemaSentence {
            words: word("clickhouseSchema.syncFailed"),
            fix: Some(fix_of_error),
            values: BTreeMap::from([
                ("version".to_string(), schema.app_version.clone()),
                (
                    "reason".to_string(),
                    schema
                        .error_message
                        .clone()
                        .unwrap_or_else(|| NO_ERROR_RECORDED.to_string()),
                ),
            ]),
            time: Some(schema.synced_at),
        });
    }

    let issue = schema.main_issue()?;
    let or_empty = |value: &Option<String>| value.clone().unwrap_or_default();
    let values = BTreeMap::from([
        ("version".to_string(), schema.app_version.clone()),
        ("table".to_string(), issue.table.clone()),
        ("column".to_string(), or_empty(&issue.column)),
        ("view".to_string(), or_empty(&issue.view)),
        (
            "telemetry".to_string(),
            issue
                .telemetry
                .clone()
                .unwrap_or_else(|| issue.table.clone()),
        ),
        ("expected".to_string(), or_empty(&issue.expected_type)),
        ("actual".to_string(), or_empty(&issue.actual_type)),
        (
            "reason".to_string(),
            issue
                .reason
                .clone()
                .unwrap_or_else(|| NO_ERROR_RECORDED.to_string()),
        ),
    ]);
    let (words, fix) = match issue.kind.as_str() {
        "ViewLeftOut" => (word("clickhouseSchema.viewLeftOut"), fix_of_issue),
        "ViewFailed" => (word("clickhouseSchema.viewFailed"), Some(fix_of_error)),
        "ColumnNotAdded" => (word("clickhouseSchema.columnNotAdded"), Some(fix_of_error)),
        "ViewLeftAsItIs" => (word("clickhouseSchema.viewLeftAsItIs"), fix_of_issue),
        // A column whose type differs: the catalogue's words.
        _ => (None, fix_of_issue),
    };
    Some(SchemaSentence {
        words,
        fix,
        values,
        time: None,
    })
}

/// The finding of what the latest ClickHouse schema sync could not do,
/// worth a look (`clickhouseSchemaFindings`); `None` when it did all.
pub fn clickhouse_schema_finding(
    schema: &ClickhouseSchema,
    install_kind: InstallKind,
) -> Option<HealthFinding> {
    let sentence = describe(schema, install_kind)?;
    let catalogue = catalogue();
    let entry = catalogue
        .finding(CLICKHOUSE_SCHEMA_DRIFT)
        .cloned()
        .unwrap_or_default();
    let mut built = finding(
        CLICKHOUSE_SCHEMA_DRIFT,
        InstallationHealthLevel::Warn,
        install_kind,
    )
    .words(sentence.words.as_deref().unwrap_or(&entry.words))
    .fix(sentence.fix.as_deref().unwrap_or(&entry.fix));
    for (key, value) in sentence.values {
        built = built.value(&key, value);
    }
    if let Some(at) = sentence.time {
        built = built.time("time", at);
    }
    Some(built.admin_path(catalogue.admin_path("migrations")).build())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sync(status: &str, issues: Value) -> Value {
        json!({
            "appVersion": "18.5.0",
            "hostName": "app-0",
            "status": status,
            "errorMessage": null,
            "issues": issues,
            "syncedAt": "2026-12-01T10:00:00.000Z",
        })
    }

    fn found(value: Value, pending: u64, install_kind: InstallKind) -> Option<HealthFinding> {
        ClickhouseSchema::read(&value, pending)
            .and_then(|schema| clickhouse_schema_finding(&schema, install_kind))
    }

    #[test]
    fn a_sync_is_read_strictly() {
        assert_eq!(ClickhouseSchema::read(&json!(null), 0), None);
        assert_eq!(
            ClickhouseSchema::read(
                &json!({"appVersion": "18.5.0", "status": "Running", "syncedAt": "2026-12-01T10:00:00Z"}),
                0
            ),
            None
        );
        let read = ClickhouseSchema::read(
            &sync(
                "Done",
                json!([{"kind": "Nonsense", "table": "Log"}, {"kind": "ColumnType", "table": " "}, {"kind": "ColumnType", "table": "Log", "column": "body"}]),
            ),
            2,
        );
        assert_eq!(read.map(|schema| schema.issues.len()), Some(1));
    }

    #[test]
    fn a_sync_that_did_all_is_said_nothing_of() {
        assert_eq!(
            found(sync("Done", json!([])), 0, InstallKind::DockerCompose),
            None
        );
    }

    #[test]
    fn a_column_of_another_type_is_the_catalogues_finding() -> Result<(), String> {
        let issues = json!([
            {"kind": "ColumnType", "table": "Log", "column": "body", "expectedType": "String", "actualType": "LowCardinality(String)"},
            {"kind": "ColumnType", "table": "Metric", "column": "value", "expectedType": "AggregateFunction(sum, Float64)", "actualType": "AggregateFunction(sum, Float32)", "isAggregate": true},
        ]);
        let said = found(sync("Done", issues.clone()), 0, InstallKind::DockerCompose)
            .ok_or("a finding")?;
        assert_eq!(said.id, CLICKHOUSE_SCHEMA_DRIFT);
        assert_eq!(said.level, InstallationHealthLevel::Warn);
        // The aggregate column first: its drift keeps views from being created.
        assert_eq!(
            said.sentence,
            "ClickHouse's Metric.value is AggregateFunction(sum, Float32), where the model of 18.5.0 has AggregateFunction(sum, Float64). The ClickHouse schema sync adds what is missing but never changes a column's type, so it stays so until a data migration changes it."
        );
        assert_eq!(
            said.fix_sentence.as_deref(),
            Some("No data migration of 18.5.0 is left to change it. Open an issue on OneUptime's GitHub with what the Migrations page lists under Database migrations: changing a ClickHouse column, or rebuilding a view, is a data migration's job.")
        );
        assert_eq!(said.admin_path.as_deref(), Some("/admin/health/migrations"));
        // Data migrations left may change it.
        let waiting = found(sync("Done", issues), 3, InstallKind::DockerCompose);
        assert!(waiting
            .and_then(|said| said.fix_sentence)
            .is_some_and(|fix| fix.starts_with("Data migrations of 18.5.0 are left to run")));
        Ok(())
    }

    #[test]
    fn a_view_left_out_comes_first_and_an_error_names_the_installs_fix() -> Result<(), String> {
        let issues = json!([
            {"kind": "ColumnNotAdded", "table": "Log", "column": "x", "reason": "disk full"},
            {"kind": "ViewLeftOut", "table": "MetricAggregate", "view": "MetricAggregateMV", "telemetry": "Metric 1-Minute Aggregates"},
        ]);
        let said = found(sync("Done", issues), 0, InstallKind::Kubernetes);
        assert_eq!(
            said.map(|said| said.sentence),
            Some("The materialized view MetricAggregateMV is missing, so Metric 1-Minute Aggregates stop filling: its table MetricAggregate has aggregate columns of an older type, and the ClickHouse schema sync of 18.5.0 does not create a view it cannot fill.".to_string())
        );
        let not_added = found(
            sync(
                "Done",
                json!([{"kind": "ColumnNotAdded", "table": "Log", "column": "x"}]),
            ),
            0,
            InstallKind::DockerComposeQuickstart,
        )
        .ok_or("a finding")?;
        assert_eq!(
            not_added.sentence,
            "The ClickHouse schema sync of 18.5.0 could not add the column x to Log, so what writes it fails. The error: no error was recorded"
        );
        assert_eq!(
            not_added.fix_sentence.as_deref(),
            Some("Fix what the error names, such as a ClickHouse host that is down or out of disk, then run the sync again: restart OneUptime with docker compose -f compose.quickstart.yml restart app.")
        );
        Ok(())
    }

    #[test]
    fn a_sync_an_error_stopped_says_when_and_why() -> Result<(), String> {
        let mut failed = sync("Failed", json!([{"kind": "ColumnType", "table": "Log"}]));
        failed["errorMessage"] = json!("Code: 243. NOT_ENOUGH_SPACE");
        let said = found(failed, 0, InstallKind::DockerCompose).ok_or("a finding")?;
        assert!(said
            .sentence
            .starts_with("The ClickHouse schema sync of 18.5.0 stopped on "));
        assert!(said
            .sentence
            .ends_with("The error: Code: 243. NOT_ENOUGH_SPACE"));
        assert!(said.times.is_some_and(|times| times.contains_key("time")));
        assert_eq!(
            said.fix_sentence.as_deref(),
            Some("Fix what the error names, such as a ClickHouse host that is down or out of disk, then run the sync again: on Kubernetes, run helm upgrade, whose migrate Job syncs the schema; on Docker Compose, restart OneUptime.")
        );
        Ok(())
    }
}
