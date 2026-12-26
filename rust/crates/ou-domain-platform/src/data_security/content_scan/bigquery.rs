//! Google BigQuery dataset content sampler (Node's `GcpDataSecurityReader.readBigQuerySample`
//! and `DataSecurityRunner.sampleBigQuery`).
//!
//! How a dataset lists its tables and gives a sample of one. Which of them a scan reads, within
//! what limits, and what is looked for in them is what it is for a database
//! ([`sample_tables`]).

use super::sampler::{
    sample_tables, tables_to_list, ContentScanResult, Exclusions, NotRead, Table, TableSample,
    TableStore, MAX_CELLS_PER_TABLE, MAX_VALUE_LENGTH,
};
use super::setup::{ScanLimits, ScanSetup};
use crate::data_security::cloud::is_valid_gcp_project_id;
use async_trait::async_trait;
use ou_data_classifier::field_collector::{FieldCollector, FieldCollectorLimits};
use ou_data_classifier::js::JsString;
use ou_data_classifier::json::JsonValue;
use ou_domain_core::cloud_savings::cloud::{ConnectionSettings, FailureKind, URI_COMPONENT};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::cloud_savings::gcp::{read_key, send_gcp_json, sign_in_with_scope};
use ou_runtime::job_places::WaitsOutside;
use percent_encoding::utf8_percent_encode;
use reqwest::Method;
use serde_json::{Map, Value};

const BIGQUERY_READ_SCOPE: &str = "https://www.googleapis.com/auth/bigquery.readonly";
const BIGQUERY_SERVICE: &str = "bigquery.googleapis.com";
const BIGQUERY_TABLE_PAGE_SIZE: usize = 500;
const BIGQUERY_TABLE_MAX_PAGES: usize = 50;
const BIGQUERY_ROW_MAX_PAGES: usize = 10;
const BIGQUERY_MAX_DEPTH: usize = 8;
/// The most characters read of one table: as many as a database's largest sample holds.
const BIGQUERY_MAX_CHARACTERS_PER_TABLE: u64 = (MAX_CELLS_PER_TABLE * MAX_VALUE_LENGTH) as u64;
/// The longest list of columns that a request names.
const BIGQUERY_MAX_COLUMN_LIST_LENGTH: usize = 4_000;

/// A column of a table, or a field of a record in one.
#[derive(Debug, Clone)]
struct BigQueryField {
    name: String,
    field_type: String,
    repeated: bool,
    fields: Vec<BigQueryField>,
    /// Whether the store's exclusions name it.
    is_left_out: bool,
}

impl BigQueryField {
    fn is_record(&self) -> bool {
        self.field_type == "RECORD" || self.field_type == "STRUCT"
    }
}

fn is_valid_dataset_id(dataset_id: &str) -> bool {
    (1..=1024).contains(&dataset_id.len())
        && dataset_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// The entries of the list `key`; none when there is no such list.
fn list<'a>(answer: &'a Map<String, Value>, key: &str) -> &'a [Value] {
    answer
        .get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

fn text<'a>(answer: &'a Map<String, Value>, key: &str) -> &'a str {
    answer
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
}

/// The fields of a schema, or of a record in it. `is_left_out` says of a field, by its path in the
/// table, whether the store's exclusions name it.
fn read_bq_fields(
    raw: &[Value],
    path: &str,
    depth: usize,
    is_left_out: &dyn Fn(&str) -> bool,
) -> Vec<BigQueryField> {
    if depth > BIGQUERY_MAX_DEPTH {
        return Vec::new();
    }
    raw.iter()
        .filter_map(|item| {
            let field = item.as_object()?;
            let name = Some(text(field, "name")).filter(|name| !name.is_empty())?;
            let path = match path {
                "" => name.to_string(),
                _ => format!("{path}.{name}"),
            };
            Some(BigQueryField {
                name: name.to_string(),
                field_type: text(field, "type").to_uppercase(),
                repeated: text(field, "mode").eq_ignore_ascii_case("REPEATED"),
                fields: read_bq_fields(list(field, "fields"), &path, depth + 1, is_left_out),
                is_left_out: is_left_out(&path),
            })
        })
        .collect()
}

/// How many values a row of these fields has at least, those left out aside.
fn count_values(fields: &[BigQueryField]) -> usize {
    fields
        .iter()
        .filter(|field| !field.is_left_out)
        .map(|field| {
            if field.is_record() {
                count_values(&field.fields)
            } else {
                1
            }
        })
        .sum()
}

fn shape_bq_single(value: &Value, field: &BigQueryField, depth: usize) -> JsonValue {
    if field.is_record() && depth < BIGQUERY_MAX_DEPTH && !value.is_null() {
        return shape_bq_row(value, &field.fields, depth + 1);
    }
    JsonValue::from(value)
}

fn shape_bq_value(value: &Value, field: &BigQueryField, depth: usize) -> JsonValue {
    if !field.repeated || value.is_null() {
        return shape_bq_single(value, field, depth);
    }
    let items = value.as_array().map(Vec::as_slice).unwrap_or_default();
    JsonValue::Array(
        items
            .iter()
            .map(|item| shape_bq_single(item.get("v").unwrap_or(&Value::Null), field, depth))
            .collect(),
    )
}

/// A row as a record: its cells, which come in the order of `fields`, under their names.
fn shape_bq_row(row: &Value, fields: &[BigQueryField], depth: usize) -> JsonValue {
    let cells = row
        .as_object()
        .map(|row| list(row, "f"))
        .unwrap_or_default();
    JsonValue::Object(
        fields
            .iter()
            .enumerate()
            .filter(|(_, field)| !field.is_left_out)
            .map(|(index, field)| {
                let cell = cells.get(index).and_then(|cell| cell.get("v"));
                (
                    JsString::from(field.name.as_str()),
                    shape_bq_value(cell.unwrap_or(&Value::Null), field, depth),
                )
            })
            .collect(),
    )
}

/// How many characters the values of a row have, those in lists and records too.
fn characters_of(value: &Value) -> u64 {
    match value {
        Value::String(text) => text.encode_utf16().count() as u64,
        Value::Array(items) => items.iter().map(characters_of).sum(),
        Value::Object(entries) => entries.values().map(characters_of).sum(),
        _ => 0,
    }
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

/// A dataset, read with one sign-in.
struct Dataset<'a> {
    clouds: &'a Clouds,
    token: String,
    /// Its name, that of its project before it.
    name: String,
    /// Where its tables are listed.
    tables_url: String,
}

impl Dataset<'_> {
    /// What Google answers, within the scan's time.
    async fn ask(
        &self,
        url: &str,
        step: &str,
        left: &ScanLimits,
    ) -> Result<Map<String, Value>, NotRead> {
        let time_left = left.time_left();
        if time_left.is_zero() {
            return Err(NotRead::OutOfTime);
        }
        let answer = send_gcp_json(
            self.clouds,
            &self.token,
            Method::GET,
            url,
            None,
            step,
            BIGQUERY_SERVICE,
            true,
        );
        match tokio::time::timeout(time_left, answer).outside().await {
            Err(_) => Err(NotRead::OutOfTime),
            Ok(Ok(Value::Object(answer))) => Ok(answer),
            Ok(Ok(_)) => Err(NotRead::Failed(format!(
                "Google Cloud did not answer the {step} in full."
            ))),
            Ok(Err(error)) if error.kind == FailureKind::Authentication => {
                Err(NotRead::Refused(error.message))
            }
            Ok(Err(error)) => Err(NotRead::Failed(error.message)),
        }
    }

    /// Its tables, of which a scan chooses. What is no table of its own, such as a view, holds
    /// nothing that is not elsewhere.
    async fn tables(&self, dataset_id: &str, left: &ScanLimits) -> Result<Vec<Table>, NotRead> {
        let wanted = tables_to_list(left);
        let mut tables: Vec<Table> = Vec::new();
        let mut page_token = String::new();
        for _ in 0..BIGQUERY_TABLE_MAX_PAGES {
            let mut url = format!("{}?maxResults={BIGQUERY_TABLE_PAGE_SIZE}", self.tables_url);
            push_page_token(&mut url, &page_token);
            let page = self.ask(&url, "tables list request", left).await?;
            for listed in list(&page, "tables").iter().filter_map(Value::as_object) {
                let table_id = listed
                    .get("tableReference")
                    .and_then(Value::as_object)
                    .map(|reference| text(reference, "tableId"))
                    .unwrap_or_default();
                if text(listed, "type").eq_ignore_ascii_case("TABLE") && !table_id.is_empty() {
                    tables.push(Table {
                        schema: dataset_id.to_string(),
                        name: table_id.to_string(),
                        estimated_rows: -1,
                    });
                }
            }
            let next = text(&page, "nextPageToken");
            if tables.len() >= wanted || next.is_empty() || next == page_token {
                break;
            }
            page_token = next.to_string();
        }
        tables.truncate(wanted);
        Ok(tables)
    }

    async fn read_table(
        &self,
        table: &Table,
        excluded: &Exclusions,
        left: &ScanLimits,
    ) -> Result<Option<TableSample>, NotRead> {
        let table_url = format!(
            "{}/{}",
            self.tables_url,
            utf8_percent_encode(&table.name, URI_COMPONENT)
        );
        let about = self
            .ask(
                &format!("{table_url}?fields=schema,numRows"),
                "table request",
                left,
            )
            .await?;
        let schema = about.get("schema").and_then(Value::as_object);
        let mut fields = read_bq_fields(
            schema
                .map(|schema| list(schema, "fields"))
                .unwrap_or_default(),
            "",
            0,
            &|path| excluded.holds_column(table, path),
        );
        let limits = FieldCollectorLimits::default();
        let values = count_values(&fields).min(limits.max_fields);
        if values == 0 {
            return Ok(None);
        }
        let rows_wanted = left
            .max_rows_per_table
            .min(MAX_CELLS_PER_TABLE / values)
            .max(1);
        let columns = select_columns(&mut fields);
        let room = left.max_bytes_total.min(BIGQUERY_MAX_CHARACTERS_PER_TABLE);
        let mut rows = FieldCollector::new(FieldCollectorLimits {
            max_values_per_field: rows_wanted.max(limits.max_values_per_field),
            ..limits
        });
        let mut characters = 0;
        let mut is_cut = false;
        let mut page_token = String::new();
        for _ in 0..BIGQUERY_ROW_MAX_PAGES {
            let rows_left = rows_wanted - rows.records();
            let mut url = format!("{table_url}/data?maxResults={rows_left}{columns}");
            push_page_token(&mut url, &page_token);
            let page = match self.ask(&url, "table data request", left).await {
                Ok(page) => page,
                // What was read of the table is looked at all the same.
                Err(NotRead::OutOfTime) if rows.records() > 0 => {
                    is_cut = true;
                    break;
                }
                Err(why) => return Err(why),
            };
            for row in list(&page, "rows").iter().take(rows_left) {
                characters += characters_of(row);
                rows.add_record(&shape_bq_row(row, &fields, 0), &table.name);
            }
            let next = text(&page, "pageToken");
            if rows.records() >= rows_wanted || next.is_empty() || next == page_token {
                break;
            }
            if characters >= room {
                is_cut = characters >= left.max_bytes_total;
                break;
            }
            page_token = next.to_string();
        }
        Ok(Some(TableSample {
            rows: rows.records(),
            fields: rows.into_fields(),
            characters,
            table_rows: text(&about, "numRows").parse().unwrap_or(-1),
            is_cut,
        }))
    }
}

fn push_page_token(url: &mut String, page_token: &str) {
    if !page_token.is_empty() {
        url.push_str(&format!(
            "&pageToken={}",
            utf8_percent_encode(page_token, URI_COMPONENT)
        ));
    }
}

/// What a request for rows adds so that columns that are left out do not come, `fields` then being
/// those that do. Where the names of the others are too long for a request, all come, and the ones
/// left out are passed over.
fn select_columns(fields: &mut Vec<BigQueryField>) -> String {
    if fields.iter().all(|field| !field.is_left_out) {
        return String::new();
    }
    let names: Vec<&str> = fields
        .iter()
        .filter(|field| !field.is_left_out)
        .map(|field| field.name.as_str())
        .collect();
    let names = utf8_percent_encode(&names.join(","), URI_COMPONENT).to_string();
    if names.len() > BIGQUERY_MAX_COLUMN_LIST_LENGTH {
        return String::new();
    }
    fields.retain(|field| !field.is_left_out);
    format!("&selectedFields={names}")
}

#[async_trait]
impl TableStore for Dataset<'_> {
    fn name_of(&self, table: &Table) -> String {
        table.name.clone()
    }

    async fn sample(
        &mut self,
        table: &Table,
        excluded: &Exclusions,
        left: &ScanLimits,
    ) -> Result<Option<TableSample>, NotRead> {
        match self.read_table(table, excluded, left).await {
            Err(NotRead::Failed(why)) => Err(NotRead::Failed(format!(
                "Could not read table {} of {}: {why}",
                table.name, self.name
            ))),
            read => read,
        }
    }
}

/// Samples a BigQuery dataset's tables (`sampleBigQuery`). Fails when Google does not let this
/// server in; anything else that goes wrong is a warning of a scan that is not complete.
pub async fn sample_bigquery_dataset(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    project_id: &str,
    dataset_id: &str,
    exclusions: &[String],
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
    let mut dataset = Dataset {
        clouds,
        token,
        name: format!("{project_id}.{dataset_id}"),
        tables_url: format!(
            "{}/projects/{}/datasets/{}/tables",
            clouds.endpoints.gcp_bigquery(),
            utf8_percent_encode(project_id, URI_COMPONENT),
            utf8_percent_encode(dataset_id, URI_COMPONENT)
        ),
    };
    let mut result = ContentScanResult {
        is_complete: true,
        // A scan that reads no table leaves the next one where it was to go on.
        next_state: previous_state.cloned(),
        ..ContentScanResult::default()
    };
    if setup.limits.max_tables == 0 {
        return Ok(result);
    }
    let not_listed = match dataset.tables(dataset_id, &setup.limits).await {
        Ok(listed) => {
            // A field of a list is written `items[].sku` where something was found in it.
            let lines: Vec<String> = exclusions
                .iter()
                .map(|line| line.replace("[]", ""))
                .collect();
            let excluded = Exclusions::read(&lines);
            sample_tables(
                &mut dataset,
                listed,
                &excluded,
                previous_state,
                setup,
                &mut result,
            )
            .await?;
            return Ok(result);
        }
        Err(NotRead::Refused(why)) => return Err(why),
        Err(NotRead::Failed(why)) => {
            format!("Could not list the tables of {}: {why}", dataset.name)
        }
        Err(NotRead::OutOfTime) => format!(
            "The tables of {} were not listed: the read reached its limit.",
            dataset.name
        ),
    };
    result.is_complete = false;
    result.warnings.push(not_listed);
    Ok(result)
}
