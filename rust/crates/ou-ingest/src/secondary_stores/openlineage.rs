//! One OpenLineage event (Node's `OpenLineageEvent.ts` and `OpenLineageIngest.recordEvent`): its
//! job, its run, the tables that it read and wrote, and which column fed which.

use super::*;
use ou_db_pg::column_lineage::{ColumnMapping, MAX_COLUMN_MAPPINGS_PER_EDGE};
use std::borrow::Cow;

/// The longest name that is kept of a dataset or a column.
const MAX_DATASET_NAME_LENGTH: usize = 500;

/// A dataset that an event names, with the columns that fed its own, where the event says it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Dataset {
    namespace: String,
    name: String,
    fed_by: Vec<ColumnFedBy>,
}

impl Dataset {
    /// The dataset as a pipeline's page names it.
    fn label(&self) -> String {
        format!("{}/{}", self.namespace, self.name)
    }
}

/// A column of a dataset, and one column that fed it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ColumnFedBy {
    column: String,
    input_namespace: String,
    input_name: String,
    input_column: String,
}

/// What the events of one request are recorded with.
pub(super) struct OpenLineageFeed<'a> {
    pub(super) project_id: &'a str,
    pub(super) catalog: &'a DatasetCatalog,
    pub(super) retention_days: i64,
}

fn read_name(value: Option<&Value>) -> Option<String> {
    let name = value.and_then(Value::as_str)?.trim();
    let name = truncate_chars(name, MAX_DATASET_NAME_LENGTH);
    (!name.is_empty()).then_some(name)
}

/// The `columnLineage` facet of a dataset: its columns, each with those that fed it.
fn read_column_lineage(dataset: &Value) -> Vec<ColumnFedBy> {
    let Some(columns) = dataset
        .get("facets")
        .and_then(|facets| facets.get("columnLineage"))
        .and_then(|facet| facet.get("fields"))
        .and_then(Value::as_object)
    else {
        return Vec::new();
    };
    columns
        .iter()
        .flat_map(|(column, field)| {
            let inputs = field.get("inputFields").and_then(Value::as_array);
            inputs.into_iter().flatten().filter_map(move |input| {
                Some(ColumnFedBy {
                    column: truncate_chars(column, MAX_DATASET_NAME_LENGTH),
                    input_namespace: read_name(input.get("namespace"))?,
                    input_name: read_name(input.get("name"))?,
                    input_column: read_name(input.get("field"))?,
                })
            })
        })
        .take(MAX_COLUMN_MAPPINGS_PER_EDGE)
        .collect()
}

/// The datasets that an event lists, each once.
fn read_datasets(listed: Option<&Value>) -> Vec<Dataset> {
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let listed = listed.and_then(Value::as_array).into_iter().flatten();
    listed
        .take(MAX_DATASETS_PER_EVENT)
        .filter_map(|dataset| {
            let namespace = read_name(dataset.get("namespace"))?;
            let name = read_name(dataset.get("name"))?;
            seen.insert((namespace.clone(), name.clone()))
                .then(|| Dataset {
                    namespace,
                    name,
                    fed_by: read_column_lineage(dataset),
                })
        })
        .collect()
}

/// The watched tables that `datasets` are, each once, in the order they were first named.
fn watched_tables(datasets: &[Dataset], catalog: &DatasetCatalog) -> Vec<Uuid> {
    let mut seen: HashSet<Uuid> = HashSet::new();
    datasets
        .iter()
        .filter_map(|dataset| catalog.match_dataset(&dataset.namespace, &dataset.name))
        .map(|table| table.id)
        .filter(|id| seen.insert(*id))
        .collect()
}

/// The columns that fed each other, by the watched tables that they are of: the one read, and
/// the one written.
fn columns_between(
    outputs: &[Dataset],
    catalog: &DatasetCatalog,
) -> HashMap<(Uuid, Uuid), Vec<ColumnMapping>> {
    let mut between: HashMap<(Uuid, Uuid), Vec<ColumnMapping>> = HashMap::new();
    let mut inputs: HashMap<(&str, &str), Option<Uuid>> = HashMap::new();
    for output in outputs.iter().filter(|output| !output.fed_by.is_empty()) {
        let Some(written) = catalog.match_dataset(&output.namespace, &output.name) else {
            continue;
        };
        for fed in &output.fed_by {
            let read = *inputs
                .entry((fed.input_namespace.as_str(), fed.input_name.as_str()))
                .or_insert_with(|| {
                    catalog
                        .match_dataset(&fed.input_namespace, &fed.input_name)
                        .map(|table| table.id)
                });
            if let Some(read) = read.filter(|read| *read != written.id) {
                between
                    .entry((read, written.id))
                    .or_default()
                    .push(ColumnMapping {
                        upstream_column: fed.input_column.clone(),
                        downstream_column: fed.column.clone(),
                    });
            }
        }
    }
    between
}

/// The edges that an event drew: its pipeline writes each table of `outputs`, from each other
/// table of `inputs`.
fn edges_of(
    inputs: &[Uuid],
    outputs: &[Uuid],
    mut columns: HashMap<(Uuid, Uuid), Vec<ColumnMapping>>,
) -> Vec<PipelineEdge> {
    let mut edges = Vec::new();
    for &downstream in outputs {
        edges.push(PipelineEdge {
            upstream: None,
            downstream,
            columns: Vec::new(),
        });
        for &upstream in inputs.iter().filter(|input| **input != downstream) {
            edges.push(PipelineEdge {
                upstream: Some(upstream),
                downstream,
                columns: columns.remove(&(upstream, downstream)).unwrap_or_default(),
            });
        }
    }
    edges
}

fn sql_state(error: &sqlx::Error) -> Option<Cow<'_, str>> {
    error.as_database_error().and_then(|error| error.code())
}

/// Whether another event of the job was written in the same moment, so that the next try finds
/// what that one wrote.
fn met_another_event(error: &sqlx::Error) -> bool {
    sql_state(error).is_some_and(|code| matches!(code.as_ref(), "23505" | "40001" | "40P01"))
}

/// Whether the database refuses what the event holds, as it would whenever it is sent again.
pub(super) fn is_refused_for_good(error: &sqlx::Error) -> bool {
    sql_state(error).is_some_and(|code| code.starts_with("22") || code.starts_with("23"))
}

impl PgSecondaryFeedStore {
    /// Whether the event named a job; then it is recorded. When another event of the job got in
    /// between it is tried again: once for the pipeline, once for the run that the other one made.
    pub(super) async fn record_openlineage_event(
        &self,
        feed: &OpenLineageFeed<'_>,
        event: &Value,
        event_time: DateTime<Utc>,
        metric_rows: &mut Vec<Value>,
    ) -> Result<bool, sqlx::Error> {
        let mut tries_left = 2;
        loop {
            let recorded = self
                .try_to_record_event(feed, event, event_time, metric_rows)
                .await;
            match recorded {
                Err(error) if tries_left > 0 && met_another_event(&error) => tries_left -= 1,
                recorded => return recorded,
            }
        }
    }

    /// The pipeline of an event, its run and its edges.
    async fn try_to_record_event(
        &self,
        feed: &OpenLineageFeed<'_>,
        event: &Value,
        event_time: DateTime<Utc>,
        metric_rows: &mut Vec<Value>,
    ) -> Result<bool, sqlx::Error> {
        let of_the_job = |name: &str| {
            event
                .get("job")
                .and_then(|job| job.get(name))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
        };
        let (Some(job_namespace), Some(job_name)) = (of_the_job("namespace"), of_the_job("name"))
        else {
            return Ok(false);
        };
        let inputs = read_datasets(event.get("inputs"));
        let outputs = read_datasets(event.get("outputs"));
        let input_labels: Vec<String> = inputs.iter().map(Dataset::label).collect();
        let output_labels: Vec<String> = outputs.iter().map(Dataset::label).collect();
        let mut pipeline = self
            .upsert_pipeline(
                feed.project_id,
                job_namespace,
                job_name,
                &input_labels,
                &output_labels,
                event_time,
            )
            .await?;
        let input_tables = watched_tables(&inputs, feed.catalog);
        let output_tables = watched_tables(&outputs, feed.catalog);

        let run = event.get("run");
        if let Some(run_id) = run
            .and_then(|run| run.get("runId"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            let event_state = event.get("eventType").and_then(Value::as_str);
            let facets = run
                .and_then(|run| run.get("facets"))
                .and_then(Value::as_object);
            let error_message = facets
                .and_then(|facets| facets.get("errorMessage"))
                .and_then(|facet| facet.get("message"))
                .and_then(Value::as_str);
            let trace_id = read_openlineage_trace_id(event, facets);
            self.record_pipeline_run(
                &mut pipeline,
                &PipelineRunRecordInput {
                    project_id: feed.project_id,
                    run_id,
                    event_state: event_state.unwrap_or("OTHER"),
                    event_time,
                    meta: PipelineRunMeta {
                        error_message,
                        scheduled_at: read_openlineage_scheduled_at(facets, event_time),
                        attempt_number: read_openlineage_attempt_number(facets),
                        trace_id: trace_id.as_deref(),
                    },
                    inputs: &input_labels,
                    outputs: &output_labels,
                    output_asset_ids: &output_tables,
                    retention_days: feed.retention_days,
                },
                metric_rows,
            )
            .await?;
        }

        let columns = columns_between(&outputs, feed.catalog);
        let edges = edges_of(&input_tables, &output_tables, columns);
        self.upsert_lineage_edges(feed.project_id, pipeline.id, &edges, event_time)
            .await?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_event_s_datasets_are_read_once_each_with_the_columns_that_fed_theirs() {
        let named = |name: &str| json!({ "namespace": "postgres://db:5432", "name": name });
        let mut orders = named(" shop.public.orders ");
        orders["facets"] = json!({ "columnLineage": { "fields": {
            "customer": { "inputFields": [
                { "namespace": "postgres://db:5432", "name": "shop.public.customers", "field": "name" },
                { "namespace": "postgres://db:5432", "name": "shop.public.customers" },
                "customers.name"
            ] },
            "total": { "transformationType": "IDENTITY" }
        } } });
        let read = read_datasets(Some(&json!([
            orders,
            named("shop.public.orders"),
            { "namespace": "postgres://db:5432" },
            named("shop.public.\u{0}refunds"),
            null
        ])));
        let names: Vec<&str> = read.iter().map(|dataset| dataset.name.as_str()).collect();
        assert_eq!(names, ["shop.public.orders", "shop.public.refunds"]);
        assert_eq!(
            read[0].fed_by,
            [ColumnFedBy {
                column: "customer".to_string(),
                input_namespace: "postgres://db:5432".to_string(),
                input_name: "shop.public.customers".to_string(),
                input_column: "name".to_string(),
            }]
        );
        assert!(read[1].fed_by.is_empty());

        let many: Vec<Value> = (0..250).map(|index| named(&format!("t{index}"))).collect();
        assert_eq!(read_datasets(Some(&Value::Array(many))).len(), 200);
        assert!(read_datasets(None).is_empty());
    }
}
