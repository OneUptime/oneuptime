//! Google BigQuery dataset content sampler (Node's `GcpDataSecurityReader.readBigQuerySample`
//! and `DataSecurityRunner.sampleBigQuery`).

use super::model_files::recognize_fields_async;
use super::sampler::ContentScanResult;
use super::setup::ScanSetup;
use crate::data_security::cloud::is_valid_gcp_project_id;
use ou_data_classifier::content_fields::{DataStoreLocationKind, LocationFindings};
use ou_data_classifier::data_confidence::DataConfidence;
use ou_data_classifier::field_classifier::{classify_field_with, FieldOptions, ModelRecognitions};
use ou_data_classifier::field_collector::{FieldCollector, FieldCollectorLimits};
use ou_data_classifier::fingerprint::FingerprintAccumulator;
use ou_data_classifier::js::JsString;
use ou_data_classifier::json::JsonValue;
use ou_data_classifier::ner_model::{
    get_model_warnings, read_model_resume_at, rotate_for_model, with_model_resume_at,
    ModelTurnTracker, CONTENT_STORE_KEY,
};
use ou_data_classifier::shadow_count::{count_shadow_field, ShadowCounts};
use ou_data_classifier::unplaced_fields::{
    describe_unplaced_field, UnplacedField, MAX_UNPLACED_FIELDS_PER_SCAN,
};
use ou_data_classifier::FieldValue;
use ou_domain_core::cloud_savings::cloud::{ConnectionSettings, FailureKind, URI_COMPONENT};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::cloud_savings::gcp::{read_key, send_gcp_json, sign_in_with_scope};
use percent_encoding::utf8_percent_encode;
use reqwest::Method;
use serde_json::{Map, Value};
use std::collections::HashMap;

const BIGQUERY_READ_SCOPE: &str = "https://www.googleapis.com/auth/bigquery.readonly";
const BIGQUERY_SERVICE: &str = "bigquery.googleapis.com";
const BIGQUERY_MAX_TABLES: usize = 500;
const BIGQUERY_MAX_ROWS_PER_TABLE: usize = 1_000;
const BIGQUERY_TABLE_PAGE_SIZE: usize = 500;
const BIGQUERY_TABLE_MAX_PAGES: usize = 20;
const BIGQUERY_ROW_MAX_PAGES: usize = 10;
const BIGQUERY_MAX_DEPTH: usize = 8;

#[derive(Debug, Clone)]
struct BigQueryField {
    name: String,
    field_type: String,
    repeated: bool,
    fields: Vec<BigQueryField>,
}

fn is_valid_dataset_id(dataset_id: &str) -> bool {
    (1..=1024).contains(&dataset_id.len())
        && dataset_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn read_bq_fields(raw: Option<&Value>, depth: usize) -> Vec<BigQueryField> {
    if depth > BIGQUERY_MAX_DEPTH {
        return Vec::new();
    }
    raw.and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter_map(|item| {
            let obj = item.as_object()?;
            let name = obj
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?
                .to_string();
            let field_type = obj
                .get("type")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_uppercase())
                .unwrap_or_default();
            let repeated = obj
                .get("mode")
                .and_then(Value::as_str)
                .is_some_and(|m| m.trim().eq_ignore_ascii_case("REPEATED"));
            Some(BigQueryField {
                name,
                field_type,
                repeated,
                fields: read_bq_fields(obj.get("fields"), depth + 1),
            })
        })
        .collect()
}

fn json_to_classifier(value: &Value) -> JsonValue {
    match value {
        Value::Null => JsonValue::Null,
        Value::Bool(b) => JsonValue::Bool(*b),
        Value::Number(n) => JsonValue::Number(n.as_f64().unwrap_or(0.0)),
        Value::String(s) => JsonValue::String(JsString::from(s.as_str())),
        Value::Array(arr) => JsonValue::Array(arr.iter().map(json_to_classifier).collect()),
        Value::Object(map) => JsonValue::Object(
            map.iter()
                .map(|(k, v)| (JsString::from(k.as_str()), json_to_classifier(v)))
                .collect(),
        ),
    }
}

fn shape_bq_single(value: Option<&Value>, field: &BigQueryField, depth: usize) -> JsonValue {
    let Some(value) = value else {
        return JsonValue::Null;
    };
    if value.is_null() {
        return JsonValue::Null;
    }
    if (field.field_type == "RECORD" || field.field_type == "STRUCT") && depth < BIGQUERY_MAX_DEPTH
    {
        return shape_bq_row(value, &field.fields, depth + 1);
    }
    json_to_classifier(value)
}

fn shape_bq_value(value: Option<&Value>, field: &BigQueryField, depth: usize) -> JsonValue {
    let Some(value) = value else {
        return JsonValue::Null;
    };
    if value.is_null() {
        return JsonValue::Null;
    }
    if field.repeated {
        let items = value
            .as_array()
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .map(|item| shape_bq_single(item.get("v"), field, depth))
            .collect();
        return JsonValue::Array(items);
    }
    shape_bq_single(Some(value), field, depth)
}

fn shape_bq_row(row: &Value, fields: &[BigQueryField], depth: usize) -> JsonValue {
    let cells = row
        .get("f")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let mut out = Vec::with_capacity(fields.len());
    for (idx, field) in fields.iter().enumerate() {
        let cell_val = cells.get(idx).and_then(|c| c.get("v"));
        out.push((
            JsString::from(field.name.as_str()),
            shape_bq_value(cell_val, field, depth),
        ));
    }
    JsonValue::Object(out)
}

/// Parses `(project_id, dataset_id)` from BigQuery's `providerResourceId`, falling back to
/// `cloud_account_number` and `name`, the dataset's own.
pub fn parse_bigquery_target(
    provider_resource_id: Option<&str>,
    cloud_account_number: Option<&str>,
    name: &str,
) -> (String, String) {
    let raw = provider_resource_id.unwrap_or_default();
    let after_projects = match raw.rfind("/projects/") {
        Some(idx) => &raw[idx + "/projects/".len()..],
        None => raw,
    };
    let (project_part, dataset_part) = match after_projects.split_once("/datasets/") {
        Some((p, d)) => (p.trim(), d.trim()),
        None => ("", ""),
    };
    let project_id = if !project_part.is_empty() {
        project_part.to_string()
    } else {
        cloud_account_number.unwrap_or_default().trim().to_string()
    };
    let dataset_id = if !dataset_part.is_empty() {
        dataset_part.to_string()
    } else {
        name.trim().to_string()
    };
    (project_id, dataset_id)
}

async fn list_bigquery_tables(
    clouds: &Clouds,
    token: &str,
    tables_url: &str,
    where_label: &str,
    max_tables: usize,
    result: &mut ContentScanResult,
) -> Result<Option<(Vec<String>, bool)>, String> {
    let mut table_ids: Vec<String> = Vec::new();
    let mut more_tables = false;
    let mut page_token = String::new();

    for _ in 0..BIGQUERY_TABLE_MAX_PAGES {
        let mut url = format!("{tables_url}?maxResults={BIGQUERY_TABLE_PAGE_SIZE}");
        if !page_token.is_empty() {
            url.push_str(&format!(
                "&pageToken={}",
                utf8_percent_encode(&page_token, URI_COMPONENT)
            ));
        }
        let response = match send_gcp_json(
            clouds,
            token,
            Method::GET,
            &url,
            None,
            "tables list request",
            BIGQUERY_SERVICE,
            true,
        )
        .await
        {
            Ok(resp) => resp,
            Err(err) if err.kind == FailureKind::Authentication => return Err(err.message),
            Err(err) => {
                result.warnings.push(format!(
                    "Could not list the tables of {where_label}: {}",
                    err.message
                ));
                result.is_complete = false;
                return Ok(None);
            }
        };
        for raw in response
            .get("tables")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
        {
            let table_type = raw
                .get("type")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default();
            let Some(table_id) = raw
                .pointer("/tableReference/tableId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if !table_type.eq_ignore_ascii_case("TABLE") {
                continue;
            }
            if table_ids.len() < max_tables {
                table_ids.push(table_id.to_string());
            } else {
                more_tables = true;
            }
        }
        let next = response
            .get("nextPageToken")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if next.is_empty() || next == page_token {
            break;
        }
        if table_ids.len() >= max_tables {
            more_tables = true;
            break;
        }
        page_token = next.to_string();
    }

    Ok(Some((table_ids, more_tables)))
}

struct BigQueryClassifyState<'a> {
    result: &'a mut ContentScanResult,
    high_confidence: &'a mut HashMap<String, Vec<String>>,
    unplaced_fields: &'a mut Vec<UnplacedField>,
    shadow_counts: &'a mut ShadowCounts,
    turn: &'a mut ModelTurnTracker,
}

async fn classify_bigquery_table(
    table_id: &str,
    next_table: Option<&str>,
    fields: &[BigQueryField],
    rows: &[JsonValue],
    setup: &ScanSetup,
    state: &mut BigQueryClassifyState<'_>,
) {
    let mut collector = FieldCollector::new(FieldCollectorLimits::default());
    for row in rows {
        collector.add_record(row, "");
    }
    state.result.objects_read += 1;
    state.result.rows_read += rows.len() as u64;
    state.result.read_log.push(table_id.to_string());

    let neighbour_names_owned: Vec<String> = fields
        .iter()
        .map(|col| format!("{table_id}.{}", col.name))
        .collect();
    let neighbour_refs: Vec<&str> = neighbour_names_owned.iter().map(String::as_str).collect();
    let collected_fields = collector.fields();
    let recognitions = if setup.model.is_some() {
        state.turn.begin();
        let owned_fields: Vec<(String, Vec<FieldValue>, bool)> = collected_fields
            .iter()
            .map(|f| (f.path.to_string(), f.values.clone(), false))
            .collect();
        let found =
            recognize_fields_async(setup.model.as_ref(), CONTENT_STORE_KEY, owned_fields).await;
        state.turn.end(table_id, next_table);
        found
    } else {
        None
    };
    let field_options = FieldOptions {
        recognitions: recognitions.as_ref().map(|r| r as &dyn ModelRecognitions),
        ..FieldOptions::default()
    };
    for field in collected_fields {
        let path_str = field.path.to_string();
        let qualified = format!("{table_id}.{path_str}");
        count_shadow_field(
            state.shadow_counts,
            &setup.shadow_detectors,
            &qualified,
            &field.values,
        );
        let classifications =
            classify_field_with(&path_str, &field.values, &setup.scanner, &field_options);
        if !classifications.is_empty() {
            for classification in &classifications {
                if classification.found.confidence == DataConfidence::High
                    && !classification.found_by_model
                {
                    let bucket = state
                        .high_confidence
                        .entry(classification.found.data_type_id.clone())
                        .or_default();
                    for val in &field.values {
                        if let FieldValue::Text(t) = val {
                            let text = t.to_string();
                            if !text.is_empty() {
                                bucket.push(text);
                            }
                        }
                    }
                }
            }
            state.result.locations.push(LocationFindings {
                location: qualified,
                location_kind: DataStoreLocationKind::Column,
                classifications,
                sample_records: None,
            });
        } else if state.unplaced_fields.len() < MAX_UNPLACED_FIELDS_PER_SCAN {
            if let Some(unplaced) = describe_unplaced_field(
                &qualified,
                &field.values,
                &neighbour_refs,
                DataStoreLocationKind::Column.as_str(),
            ) {
                state.unplaced_fields.push(unplaced);
            }
        }
    }
}

/// Samples a BigQuery dataset's tables and classifies their fields (`sampleBigQuery`).
pub async fn sample_bigquery_dataset(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    project_id: &str,
    dataset_id: &str,
    previous_state: Option<&Map<String, Value>>,
    setup: &ScanSetup,
) -> Result<ContentScanResult, String> {
    let project_id = project_id.trim();
    let dataset_id = dataset_id.trim();
    if !is_valid_gcp_project_id(project_id) {
        return Err(format!("Invalid Google Cloud project ID \"{project_id}\"."));
    }
    if !is_valid_dataset_id(dataset_id) {
        return Err("A dataset's id is letters, digits and underscores.".to_string());
    }

    let key = read_key(settings).map_err(|e| e.message)?;
    let token = sign_in_with_scope(clouds, settings, &key, BIGQUERY_READ_SCOPE)
        .await
        .map_err(|e| e.message)?;

    let max_tables = setup.limits.max_tables.min(BIGQUERY_MAX_TABLES);
    let max_rows = setup
        .limits
        .max_rows_per_table
        .min(BIGQUERY_MAX_ROWS_PER_TABLE);
    let where_label = format!("{project_id}.{dataset_id}");
    let mut result = ContentScanResult {
        is_complete: true,
        ..ContentScanResult::default()
    };
    if max_tables == 0 {
        return Ok(result);
    }

    let tables_url = format!(
        "{}/projects/{}/datasets/{}/tables",
        clouds.endpoints.gcp_bigquery(),
        utf8_percent_encode(project_id, URI_COMPONENT),
        utf8_percent_encode(dataset_id, URI_COMPONENT)
    );

    let Some((mut table_ids, more_tables)) = list_bigquery_tables(
        clouds,
        &token,
        &tables_url,
        &where_label,
        max_tables,
        &mut result,
    )
    .await?
    else {
        return Ok(result);
    };

    let mut fingerprints = FingerprintAccumulator::new(&setup.fingerprint_key);
    let mut high_confidence: HashMap<String, Vec<String>> = HashMap::new();
    let mut unplaced_fields: Vec<UnplacedField> = Vec::new();
    let mut shadow_counts = ShadowCounts::new();

    let prev_val = previous_state.cloned().map(Value::Object);
    let resume_at = read_model_resume_at(prev_val.as_ref());
    let mut turn = ModelTurnTracker::new(setup.model.as_ref(), resume_at.clone());
    if turn.is_turning() {
        table_ids = rotate_for_model(&table_ids, |id| id.as_str(), resume_at.as_deref());
    }

    for (idx, table_id) in table_ids.iter().enumerate() {
        let table_url = format!(
            "{tables_url}/{}",
            utf8_percent_encode(table_id, URI_COMPONENT)
        );
        let schema_resp = match send_gcp_json(
            clouds,
            &token,
            Method::GET,
            &format!("{table_url}?fields=schema"),
            None,
            "table request",
            BIGQUERY_SERVICE,
            true,
        )
        .await
        {
            Ok(resp) => resp,
            Err(err) if err.kind == FailureKind::Authentication => return Err(err.message),
            Err(err) => {
                result.warnings.push(format!(
                    "Could not read table {table_id} of {where_label}: {}",
                    err.message
                ));
                result.is_complete = false;
                continue;
            }
        };
        let fields = read_bq_fields(schema_resp.pointer("/schema/fields"), 0);
        let mut rows: Vec<JsonValue> = Vec::new();
        let mut row_token = String::new();
        let mut row_failed = false;

        for _ in 0..BIGQUERY_ROW_MAX_PAGES {
            if rows.len() >= max_rows {
                break;
            }
            let remaining = max_rows - rows.len();
            let mut data_url = format!("{table_url}/data?maxResults={remaining}");
            if !row_token.is_empty() {
                data_url.push_str(&format!(
                    "&pageToken={}",
                    utf8_percent_encode(&row_token, URI_COMPONENT)
                ));
            }
            let data = match send_gcp_json(
                clouds,
                &token,
                Method::GET,
                &data_url,
                None,
                "table data request",
                BIGQUERY_SERVICE,
                true,
            )
            .await
            {
                Ok(resp) => resp,
                Err(err) if err.kind == FailureKind::Authentication => return Err(err.message),
                Err(err) => {
                    result.warnings.push(format!(
                        "Could not read table {table_id} of {where_label}: {}",
                        err.message
                    ));
                    result.is_complete = false;
                    row_failed = true;
                    break;
                }
            };
            for raw_row in data
                .get("rows")
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice)
            {
                if rows.len() >= max_rows {
                    break;
                }
                rows.push(shape_bq_row(raw_row, &fields, 0));
            }
            let next = data
                .get("pageToken")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default();
            if next.is_empty() || next == row_token {
                break;
            }
            row_token = next.to_string();
        }
        if row_failed {
            continue;
        }

        let next_table = if table_ids.len() > 1 {
            table_ids
                .get((idx + 1) % table_ids.len())
                .map(String::as_str)
        } else {
            None
        };
        let mut classify_state = BigQueryClassifyState {
            result: &mut result,
            high_confidence: &mut high_confidence,
            unplaced_fields: &mut unplaced_fields,
            shadow_counts: &mut shadow_counts,
            turn: &mut turn,
        };
        classify_bigquery_table(
            table_id,
            next_table,
            &fields,
            &rows,
            setup,
            &mut classify_state,
        )
        .await;
    }

    for warning in get_model_warnings(setup.model.as_ref(), CONTENT_STORE_KEY) {
        result.warnings.push(warning);
    }
    if turn.is_turning() || previous_state.is_some() {
        let next_val = with_model_resume_at(prev_val.as_ref(), turn.next_resume_at().as_deref());
        if let Value::Object(map) = next_val {
            result.next_state = Some(map);
        }
    }

    result.unplaced_fields = unplaced_fields;
    if !setup.shadow_detectors.is_empty() {
        result.shadow_counts = shadow_counts;
    }

    if more_tables {
        result.warnings.push(format!(
            "{where_label} has more tables than one sample reads: the first {} were read.",
            table_ids.len()
        ));
        result.is_complete = false;
    }

    for (dt, values) in high_confidence {
        for v in values {
            fingerprints.add(&dt, &v, DataConfidence::High);
        }
    }
    result.fingerprints = fingerprints.fingerprints();
    Ok(result)
}
