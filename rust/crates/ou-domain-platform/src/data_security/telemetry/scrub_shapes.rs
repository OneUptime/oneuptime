//! Describes a telemetry finding's place as names and value shapes — never raw values — for
//! OneUptime AI's scrub rule writer (Node's `TelemetryScrubShapes.ts` at `9d77202ce4e`).

use super::occurrences::{get_occurrence_window, plan_occurrence_read, OccurrencePlan};
use super::scanner::{append_owners_in, append_where, TelemetryReadWindow};
use super::scrub_proof::{
    attribute_key_of_target, read_scrub_place_values, scrub_finding_category, ScrubPlanFinding,
    ScrubPlanFindingRecord, ScrubProofFinding,
};
use crate::data_security::ai::scrub_writer::{ScrubRuleWriterPlace, ScrubRuleWriterShape};
use crate::data_security::content_scan::setup::ScanSetup;
use chrono::{DateTime, Utc};
use ou_data_classifier::data_type_catalog::built_in_data_type;
use ou_data_classifier::unplaced_fields::describe_unplaced_field;
use ou_data_classifier::FieldValue;
use ou_database_agent::js::locale_compare;
use ou_db_ch::{ClickHouseClient, QuerySettings, Statement, TimeoutOverflowMode};
use serde_json::Value;
use std::collections::HashMap;
use uuid::Uuid;

/// Most records whose attribute names are read for neighbour keys (`NEIGHBOUR_RECORDS_READ`).
const NEIGHBOUR_RECORDS_READ: usize = 50;
/// Most attribute names read per record (`NEIGHBOUR_KEYS_PER_RECORD`).
const NEIGHBOUR_KEYS_PER_RECORD: usize = 64;
/// ClickHouse query timeout in seconds (`NEIGHBOUR_READ_TIME_LIMIT_IN_SECONDS`).
const NEIGHBOUR_READ_TIME_LIMIT_IN_SECONDS: u32 = 15;

/// Reads the commonest neighbour attribute keys in a service's newest records (`readNeighbourKeys`).
pub async fn read_neighbour_keys(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    plan: &OccurrencePlan,
    service_id: &str,
    leave_out: Option<&str>,
    now: DateTime<Utc>,
) -> Vec<String> {
    let window = get_occurrence_window(now);
    let def = plan.source.definition();
    let mut stmt = Statement::new();
    stmt.push_sql(&format!(
        "SELECT arraySlice(mapKeys(attributes), 1, {NEIGHBOUR_KEYS_PER_RECORD}) AS readKeys FROM "
    ));
    stmt.push_sql(def.table);
    append_where(
        &mut stmt,
        def,
        TelemetryReadWindow {
            project_id,
            since: window.0,
            until: window.1,
        },
    );
    append_owners_in(&mut stmt, def, &[service_id.to_string()]);
    stmt.push_sql(" ORDER BY ");
    stmt.push_sql(def.time_column);
    stmt.push_sql(&format!(" DESC LIMIT {NEIGHBOUR_RECORDS_READ}"));

    let settings = QuerySettings {
        max_execution_time_secs: Some(NEIGHBOUR_READ_TIME_LIMIT_IN_SECONDS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::background()
    };
    let rows = match clickhouse
        .query_statement_json_values(&stmt, &settings)
        .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(
                %project_id,
                service_id,
                %error,
                "DataSecurity: could not read neighbour attribute keys"
            );
            return Vec::new();
        }
    };
    let mut counts: HashMap<String, usize> = HashMap::new();
    for row in rows {
        if let Some(arr) = row.get("readKeys").and_then(Value::as_array) {
            for item in arr {
                if let Some(key) = item.as_str() {
                    if !key.is_empty() && Some(key) != leave_out {
                        *counts.entry(key.to_string()).or_default() += 1;
                    }
                }
            }
        }
    }
    let mut pairs: Vec<(String, usize)> = counts.into_iter().collect();
    pairs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| locale_compare(&a.0, &b.0)));
    pairs.into_iter().map(|(k, _)| k).collect()
}

/// Describes one finding place as value shapes and neighbour attribute keys (`describeScrubPlace`).
/// Never includes raw values. Returns `None` when no values could be read or shaped.
#[allow(clippy::too_many_arguments)]
pub async fn describe_scrub_place(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    reference: &str,
    finding: &ScrubPlanFindingRecord,
    data_type_name: &str,
    service_id: &str,
    setup: &ScanSetup,
    now: DateTime<Utc>,
) -> Option<ScrubRuleWriterPlace> {
    let plan = plan_occurrence_read(Some(&finding.kind), Some(&finding.location))?;
    let proof_finding = ScrubProofFinding {
        finding_id: Some(&finding.finding_id),
        kind: &finding.kind,
        data_type_id: &finding.data_type_id,
        location: &finding.location,
        sample_records: &finding.sample_records,
        last_seen_at: finding.last_seen_at,
        is_found_by_model: finding.is_found_by_model,
    };
    let (holding, others) = read_scrub_place_values(
        clickhouse,
        project_id,
        &proof_finding,
        service_id,
        setup,
        now,
    )
    .await?;
    let shaped: &[String] = if !holding.is_empty() {
        &holding
    } else {
        &others
    };
    let field_values: Vec<FieldValue> = shaped
        .iter()
        .map(|s| FieldValue::from(s.as_str()))
        .collect();
    let attribute_key = attribute_key_of_target(&finding.target).map(str::to_string);
    let neighbours = read_neighbour_keys(
        clickhouse,
        project_id,
        &plan,
        service_id,
        finding.target.key.as_deref(),
        now,
    )
    .await;
    let neighbour_refs: Vec<&str> = neighbours.iter().map(String::as_str).collect();
    let location_kind = if attribute_key.is_some() {
        "Attribute"
    } else {
        "Body"
    };
    let described = describe_unplaced_field(
        &finding.location,
        &field_values,
        &neighbour_refs,
        location_kind,
    )?;

    let plan_finding = ScrubPlanFinding {
        data_type_id: &finding.data_type_id,
        data_category: finding.data_category.as_deref(),
        location: &finding.location,
        target: &finding.target,
        project_type: finding.project_type.as_ref(),
    };
    let category = match scrub_finding_category(&plan_finding) {
        "" => "Contact and identity".to_string(),
        cat => cat.to_string(),
    };
    let found_by =
        if built_in_data_type(&finding.data_type_id).is_some_and(|dt| dt.is_found_by_name) {
            "name"
        } else {
            "value"
        };

    Some(ScrubRuleWriterPlace {
        reference: reference.to_string(),
        data_type_id: finding.data_type_id.clone(),
        data_type_name: data_type_name.to_string(),
        category,
        found_by,
        signal: finding.target.signal,
        location: finding.location.clone(),
        attribute_key,
        location_kind: described.location_kind,
        neighbours: described.neighbours,
        shapes: described
            .shapes
            .into_iter()
            .map(|s| ScrubRuleWriterShape {
                shape: s.shape,
                share: s.share,
            })
            .collect(),
        value_count: described.value_count,
        average_length: described.average_length,
    })
}
