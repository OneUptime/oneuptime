//! What a reconciliation of two tables compares, how far they may be apart and how often it
//! looks (`DataReconciliationService`, `getDataReconciliationError`).

use super::{bad, number, SettingsChecks, Together};
use crate::js;
use ou_db_pg::{relation_id, DbError, PgRow};
use serde_json::Value;

pub(super) const CHECKS: &[SettingsChecks] = &[SettingsChecks {
    table: "DataReconciliation",
    on_create,
    on_update,
    together: &[DEFINITION],
}];

/// How often a reconciliation can run, and does when nothing is said, in minutes.
const INTERVALS: [f64; 4] = [15.0, 60.0, 360.0, 1_440.0];
const DEFAULT_INTERVAL: i64 = 60;

/// The two tables, each by the names of its reference and its title.
const TABLES: [([&str; 2], &str); 2] = [
    (["sourceDataAssetId", "sourceDataAsset"], "Source Table"),
    (["targetDataAssetId", "targetDataAsset"], "Target Table"),
];

fn on_create(data: &mut PgRow) -> Result<(), DbError> {
    for (names, title) in TABLES {
        if relation_id::read_into_id_column(data, &names, title)?.is_none() {
            return Err(bad(
                "A reconciliation needs its two tables: a source and a target.",
            ));
        }
    }
    check_interval(data)?;
    if js::is_falsy(data.get("intervalInMinutes")) {
        data.insert(
            "intervalInMinutes".to_string(),
            Value::from(DEFAULT_INTERVAL),
        );
    }
    Ok(())
}

fn on_update(data: &mut PgRow) -> Result<(), DbError> {
    for (names, title) in TABLES {
        relation_id::read_into_id_column(data, &names, title)?;
    }
    check_interval(data)
}

fn check_interval(data: &PgRow) -> Result<(), DbError> {
    let interval = data
        .get("intervalInMinutes")
        .filter(|interval| !interval.is_null());
    match interval {
        Some(interval) if !INTERVALS.contains(&js::to_number(interval)) => Err(bad("A reconciliation runs every 15 minutes, hour, 6 hours or day: its interval is 15, 60, 360 or 1440.")),
        _ => Ok(()),
    }
}

/// What is read on each side, and how far apart the two may be. An update is judged by the
/// record it leaves, however that was saved before.
const DEFINITION: Together = Together {
    columns: &[
        "toleranceType",
        "tolerance",
        "sourceMeasure",
        "sourceColumnName",
        "sourceCustomSql",
        "targetMeasure",
        "targetColumnName",
        "targetCustomSql",
    ],
    refusal: definition_refusal,
    keeps_stored: false,
};

fn definition_refusal(reconciliation: &PgRow) -> Option<String> {
    let text = |column: &str| reconciliation.get(column).and_then(Value::as_str);
    if !matches!(text("toleranceType"), Some("Absolute" | "Percent")) {
        return Some("A reconciliation's tolerance is Absolute or Percent.".to_string());
    }
    let tolerance = reconciliation.get("tolerance").and_then(number);
    if !tolerance.is_some_and(|tolerance| tolerance >= 0.0) {
        return Some("A reconciliation's tolerance is a number, 0 or more: 0 means the two must agree exactly.".to_string());
    }
    let has = |column: &str| text(column).is_some_and(|text| !js::trim(text).is_empty());
    ["source", "target"].into_iter().find_map(|side| {
        let measure = text(&format!("{side}Measure"));
        match measure {
            Some("Row Count") => None,
            Some(measure @ ("Sum" | "Distinct Count")) => (!has(&format!("{side}ColumnName")))
                .then(|| format!("The {side}'s {measure} needs a column.")),
            Some("Custom SQL") => (!has(&format!("{side}CustomSql")))
                .then(|| format!("The {side}'s Custom SQL needs a query.")),
            _ => Some(format!(
                "The {side}'s measure is Row Count, Sum, Distinct Count or Custom SQL."
            )),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::super::tests::saved;
    use super::*;
    use serde_json::json;

    /// A reconciliation of two tables, changed by `change`.
    fn with(change: Value) -> Result<Value, String> {
        let mut written = json!({
            "sourceDataAssetId": "11111111-1111-4111-8111-111111111111",
            "targetDataAsset": { "_id": "22222222-2222-4222-8222-222222222222" },
            "toleranceType": "Percent",
            "tolerance": 0,
            "sourceMeasure": "Row Count",
            "targetMeasure": "Row Count",
        });
        for (column, value) in change.as_object().into_iter().flatten() {
            written[column] = value.clone();
        }
        saved(CHECKS, "DataReconciliation", written)
    }

    #[test]
    fn a_reconciliation_compares_two_tables_every_hour_unless_told_otherwise() -> Result<(), String>
    {
        let made = with(json!({}))?;
        assert_eq!(made["intervalInMinutes"], json!(60));
        assert_eq!(
            made["targetDataAssetId"],
            json!("22222222-2222-4222-8222-222222222222")
        );
        assert_eq!(
            with(json!({ "intervalInMinutes": "15" }))?["intervalInMinutes"],
            json!("15")
        );
        Ok(())
    }

    #[test]
    fn a_reconciliation_that_cannot_run_says_what_it_needs() {
        for (change, answer) in [
            (
                json!({ "sourceDataAssetId": null }),
                "A reconciliation needs its two tables: a source and a target.",
            ),
            (
                json!({ "toleranceType": "" }),
                "A reconciliation's tolerance is Absolute or Percent.",
            ),
            (
                json!({ "tolerance": -1 }),
                "A reconciliation's tolerance is a number, 0 or more: 0 means the two must agree exactly.",
            ),
            (
                json!({ "tolerance": "" }),
                "A reconciliation's tolerance is a number, 0 or more: 0 means the two must agree exactly.",
            ),
            (
                json!({ "sourceMeasure": "Rows" }),
                "The source's measure is Row Count, Sum, Distinct Count or Custom SQL.",
            ),
            (
                json!({ "targetMeasure": "Sum", "targetColumnName": " " }),
                "The target's Sum needs a column.",
            ),
            (
                json!({ "targetMeasure": "Custom SQL" }),
                "The target's Custom SQL needs a query.",
            ),
            (
                json!({ "intervalInMinutes": 12 }),
                "A reconciliation runs every 15 minutes, hour, 6 hours or day: its interval is 15, 60, 360 or 1440.",
            ),
        ] {
            assert_eq!(with(change.clone()).err().as_deref(), Some(answer), "{change}");
        }
        for change in [
            json!({ "targetMeasure": "Distinct Count", "targetColumnName": "id" }),
            json!({ "sourceMeasure": "Custom SQL", "sourceCustomSql": "SELECT 1" }),
            json!({ "tolerance": "0.5", "toleranceType": "Absolute" }),
        ] {
            assert!(with(change.clone()).is_ok(), "{change}");
        }
    }
}
