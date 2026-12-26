use super::*;
use ou_db_pg::announce_insert;
use ou_db_pg::column_lineage::{
    mappings_json, merge_column_mappings, read_column_mappings, ColumnMapping,
};

struct RecordedPipelineRun {
    is_new_run: bool,
    was_final: bool,
    final_state: String,
    started_at: DateTime<Utc>,
    ended_at: Option<DateTime<Utc>>,
    duration_in_seconds: Option<i64>,
    duration_secs: Option<i32>,
    stored_error: Option<String>,
}

pub(super) struct PipelineRunRecordInput<'a> {
    pub(super) project_id: &'a str,
    pub(super) run_id: &'a str,
    pub(super) event_state: &'a str,
    pub(super) event_time: DateTime<Utc>,
    pub(super) meta: PipelineRunMeta<'a>,
    pub(super) inputs: &'a [String],
    pub(super) outputs: &'a [String],
    pub(super) output_asset_ids: &'a [Uuid],
    pub(super) retention_days: i64,
}

struct NormalizedPipelineRun<'a> {
    project_id: &'a str,
    run_id_trimmed: &'a str,
    state_upper: &'a str,
    is_final: bool,
    is_failed: bool,
    event_time: DateTime<Utc>,
}

pub(super) struct DbtTablesRecordInput<'a> {
    pub(super) project_id: Uuid,
    pub(super) manifest: &'a DbtManifestRead,
    pub(super) project_name: &'a str,
    pub(super) matched: &'a [(String, Uuid)],
    pub(super) matched_by_uid: &'a HashMap<String, Uuid>,
    pub(super) results: &'a HashMap<&'a str, &'a DbtNodeResult>,
    pub(super) pipeline_id: Uuid,
    pub(super) now: DateTime<Utc>,
}

impl PgSecondaryFeedStore {
    pub(super) async fn upsert_pipeline(
        &self,
        project_id: &str,
        job_namespace: &str,
        job_name: &str,
        inputs: &[String],
        outputs: &[String],
        at: DateTime<Utc>,
    ) -> Result<KeptPipeline, sqlx::Error> {
        let pipeline_key = truncate_chars(&format!("{job_namespace}/{job_name}"), 500);
        let ns_trimmed = truncate_chars(job_namespace, 500);
        let name_trimmed = truncate_chars(job_name, 500);

        let existing = sqlx::query(
            r#"SELECT "_id" AS id,
                      "jobNamespace" AS job_namespace,
                      "jobName" AS job_name,
                      "inputs" AS inputs,
                      "outputs" AS outputs,
                      "runCount" AS run_count,
                      "lastRunId" AS last_run_id,
                      "lastRunStartedAt" AS last_run_started_at,
                      "typicalRunDurationInSeconds" AS typical_run_duration_in_seconds,
                      "expectedRunIntervalInSeconds" AS expected_run_interval_in_seconds,
                      "circuitBreakerStoppedAt" AS circuit_breaker_stopped_at
               FROM "DataPipeline"
               WHERE "projectId" = $1::uuid
                 AND "pipelineKey" = $2
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(&pipeline_key)
        .fetch_optional(&self.pool)
        .await?;

        if let Some(row) = existing {
            let id: Uuid = row.try_get("id")?;
            let existing_inputs: Option<Value> = row.try_get("inputs")?;
            let existing_outputs: Option<Value> = row.try_get("outputs")?;
            let merged_inputs = merge_dataset_labels(existing_inputs.as_ref(), inputs);
            let merged_outputs = merge_dataset_labels(existing_outputs.as_ref(), outputs);
            sqlx::query(
                r#"UPDATE "DataPipeline"
                   SET "inputs" = $2,
                       "outputs" = $3,
                       "updatedAt" = now(),
                       "version" = "version" + 1
                   WHERE "_id" = $1"#,
            )
            .bind(id)
            .bind(Value::Array(
                merged_inputs.into_iter().map(Value::String).collect(),
            ))
            .bind(Value::Array(
                merged_outputs.into_iter().map(Value::String).collect(),
            ))
            .execute(&self.pool)
            .await?;
            return Ok(KeptPipeline {
                id,
                job_namespace: row.try_get("job_namespace")?,
                job_name: row.try_get("job_name")?,
                run_count: row.try_get::<Option<i32>, _>("run_count")?.unwrap_or(0),
                last_run_id: row.try_get("last_run_id")?,
                last_run_started_at: row.try_get("last_run_started_at")?,
                typical_run_duration_in_seconds: row
                    .try_get::<Option<i32>, _>("typical_run_duration_in_seconds")?
                    .map(i64::from),
                expected_run_interval_in_seconds: row
                    .try_get::<Option<i32>, _>("expected_run_interval_in_seconds")?
                    .map(i64::from),
                circuit_breaker_stopped_at: row.try_get("circuit_breaker_stopped_at")?,
            });
        }

        let new_id = Uuid::new_v4();
        let merged_inputs = merge_dataset_labels(None, inputs);
        let merged_outputs = merge_dataset_labels(None, outputs);
        sqlx::query(
            r#"INSERT INTO "DataPipeline"
                 ("_id", "projectId", "jobNamespace", "jobName", "pipelineKey", "inputs", "outputs", "runCount", "firstSeenAt", "version", "createdByActorType")
               VALUES ($1, $2::uuid, $3, $4, $5, $6, $7, 0, $8, 1, 'System')"#,
        )
        .bind(new_id)
        .bind(project_id)
        .bind(&ns_trimmed)
        .bind(&name_trimmed)
        .bind(&pipeline_key)
        .bind(Value::Array(
            merged_inputs.into_iter().map(Value::String).collect(),
        ))
        .bind(Value::Array(
            merged_outputs.into_iter().map(Value::String).collect(),
        ))
        .bind(at)
        .execute(&self.pool)
        .await?;
        self.pipeline_first_seen(project_id, new_id).await;
        announce_insert("DataPipeline", &[new_id]).await;
        Ok(KeptPipeline {
            id: new_id,
            job_namespace: ns_trimmed,
            job_name: name_trimmed,
            run_count: 0,
            last_run_id: None,
            last_run_started_at: None,
            typical_run_duration_in_seconds: None,
            expected_run_interval_in_seconds: None,
            circuit_breaker_stopped_at: None,
        })
    }

    pub(super) async fn learn_expected_interval(
        &self,
        data_pipeline_id: Uuid,
    ) -> Result<Option<i64>, sqlx::Error> {
        type StartRow = (Option<DateTime<Utc>>, Option<DateTime<Utc>>);
        let rows: Vec<StartRow> = sqlx::query_as(
            r#"SELECT "startedAt", "scheduledAt" FROM "DataPipelineRun"
               WHERE "dataPipelineId" = $1 AND "deletedAt" IS NULL
               ORDER BY "startedAt" DESC LIMIT $2"#,
        )
        .bind(data_pipeline_id)
        .bind(i64::try_from(RUNS_FOR_EXPECTED_INTERVAL).unwrap_or(50))
        .fetch_all(&self.pool)
        .await?;
        let starts: Vec<DateTime<Utc>> = rows
            .into_iter()
            .filter_map(|(started_at, scheduled_at)| scheduled_at.or(started_at))
            .collect();
        Ok(expected_interval_in_seconds(&starts))
    }

    pub(super) async fn learn_typical_duration(
        &self,
        data_pipeline_id: Uuid,
    ) -> Result<Option<i64>, sqlx::Error> {
        let rows: Vec<Option<i32>> = sqlx::query_scalar(
            r#"SELECT "durationInSeconds" FROM "DataPipelineRun"
               WHERE "dataPipelineId" = $1 AND "state" = 'COMPLETE' AND "deletedAt" IS NULL
               ORDER BY "startedAt" DESC LIMIT $2"#,
        )
        .bind(data_pipeline_id)
        .bind(i64::try_from(RUNS_FOR_TYPICAL_DURATION).unwrap_or(20))
        .fetch_all(&self.pool)
        .await?;
        let durations: Vec<i64> = rows.into_iter().flatten().map(i64::from).collect();
        Ok(typical_duration_in_seconds(&durations))
    }

    pub(super) async fn record_pipeline_run(
        &self,
        pipeline: &mut KeptPipeline,
        input: &PipelineRunRecordInput<'_>,
        metric_rows: &mut Vec<Value>,
    ) -> Result<(), sqlx::Error> {
        let run_id_trimmed = truncate_chars(input.run_id, 100);
        let state_upper = truncate_chars(&input.event_state.trim().to_ascii_uppercase(), 100);
        let run = NormalizedPipelineRun {
            project_id: input.project_id,
            run_id_trimmed: &run_id_trimmed,
            state_upper: &state_upper,
            is_final: is_final_run_state(&state_upper),
            is_failed: is_failed_run_state(&state_upper),
            event_time: input.event_time,
        };

        let recorded = self
            .upsert_pipeline_run_row(
                pipeline.id,
                &run,
                &input.meta,
                input.inputs,
                input.outputs,
                input.output_asset_ids,
            )
            .await?;

        self.update_pipeline_summary_and_metrics(
            pipeline,
            &run,
            recorded,
            metric_rows,
            input.retention_days,
        )
        .await
    }

    async fn upsert_pipeline_run_row(
        &self,
        pipeline_id: Uuid,
        run: &NormalizedPipelineRun<'_>,
        meta: &PipelineRunMeta<'_>,
        inputs: &[String],
        outputs: &[String],
        output_asset_ids: &[Uuid],
    ) -> Result<RecordedPipelineRun, sqlx::Error> {
        let NormalizedPipelineRun {
            project_id,
            run_id_trimmed,
            state_upper,
            is_final,
            is_failed,
            event_time,
        } = *run;
        let existing = sqlx::query(
            r#"SELECT "_id" AS id,
                      "state" AS state,
                      "startedAt" AS started_at,
                      "scheduledAt" AS scheduled_at,
                      "endedAt" AS ended_at,
                      "inputs" AS inputs,
                      "outputs" AS outputs,
                      "outputDataAssetIds" AS output_asset_ids
               FROM "DataPipelineRun"
               WHERE "dataPipelineId" = $1
                 AND "runId" = $2
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(pipeline_id)
        .bind(run_id_trimmed)
        .fetch_optional(&self.pool)
        .await?;

        let prev_state = existing
            .as_ref()
            .and_then(|r| r.try_get::<String, _>("state").ok());
        let was_final = prev_state.as_deref().is_some_and(is_final_run_state);
        // A late RUNNING/START event never reopens a run that already ended.
        let final_state = if was_final && !is_final {
            prev_state.unwrap_or_else(|| state_upper.to_string())
        } else {
            state_upper.to_string()
        };

        let existing_started: Option<DateTime<Utc>> = existing
            .as_ref()
            .and_then(|r| r.try_get("started_at").ok().flatten());
        let started_at = match existing_started {
            Some(prev) if prev < event_time => prev,
            _ => event_time,
        };
        let existing_ended: Option<DateTime<Utc>> = existing
            .as_ref()
            .and_then(|r| r.try_get("ended_at").ok().flatten());
        let ended_at = if is_final {
            Some(event_time)
        } else {
            existing_ended
        };
        let duration_in_seconds: Option<i64> = ended_at.map(|end| {
            let diff_ms = (end.timestamp_millis() - started_at.timestamp_millis()).max(0);
            (diff_ms + 500) / 1000
        });
        let duration_secs: Option<i32> =
            duration_in_seconds.map(|d| i32::try_from(d).unwrap_or(i32::MAX));
        let stored_error: Option<String> = if is_failed || state_upper == "RESCHEDULED" {
            meta.error_message
                .map(|e| truncate_chars(e.trim(), MAX_ERROR_LENGTH))
                .filter(|e| !e.is_empty())
        } else {
            None
        };
        let stored_trace_id: Option<String> = meta
            .trace_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| truncate_chars(s, 100));

        let existing_inputs: Option<Value> = existing
            .as_ref()
            .and_then(|r| r.try_get("inputs").ok().flatten());
        let existing_outputs: Option<Value> = existing
            .as_ref()
            .and_then(|r| r.try_get("outputs").ok().flatten());
        let existing_output_ids: Option<Value> = existing
            .as_ref()
            .and_then(|r| r.try_get("output_asset_ids").ok().flatten());

        let merged_inputs = merge_dataset_labels(existing_inputs.as_ref(), inputs);
        let merged_outputs = merge_dataset_labels(existing_outputs.as_ref(), outputs);
        let output_id_strings: Vec<String> = output_asset_ids.iter().map(Uuid::to_string).collect();
        let merged_output_ids =
            merge_dataset_labels(existing_output_ids.as_ref(), &output_id_strings);

        let is_new_run = existing.is_none();

        if let Some(row) = existing {
            let existing_id: Uuid = row.try_get("id")?;
            sqlx::query(
                r#"UPDATE "DataPipelineRun"
                   SET "state" = $2,
                       "startedAt" = $3,
                       "endedAt" = $4,
                       "durationInSeconds" = $5,
                       "errorMessage" = COALESCE($6, "errorMessage"),
                       "scheduledAt" = COALESCE("scheduledAt", $7),
                       "attemptNumber" = COALESCE($8, "attemptNumber"),
                       "traceId" = COALESCE($9, "traceId"),
                       "inputs" = $10,
                       "outputs" = $11,
                       "outputDataAssetIds" = $12,
                       "updatedAt" = now(),
                       "version" = "version" + 1
                   WHERE "_id" = $1"#,
            )
            .bind(existing_id)
            .bind(&final_state)
            .bind(started_at)
            .bind(ended_at)
            .bind(duration_secs)
            .bind(&stored_error)
            .bind(meta.scheduled_at)
            .bind(meta.attempt_number)
            .bind(&stored_trace_id)
            .bind(Value::Array(
                merged_inputs.into_iter().map(Value::String).collect(),
            ))
            .bind(Value::Array(
                merged_outputs.into_iter().map(Value::String).collect(),
            ))
            .bind(Value::Array(
                merged_output_ids.into_iter().map(Value::String).collect(),
            ))
            .execute(&self.pool)
            .await?;
        } else {
            let new_run_id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "DataPipelineRun"
                     ("_id", "projectId", "dataPipelineId", "runId", "state", "startedAt", "endedAt",
                      "durationInSeconds", "errorMessage", "scheduledAt", "attemptNumber", "traceId",
                      "inputs", "outputs", "outputDataAssetIds", "version", "createdByActorType")
                   VALUES ($1, $2::uuid, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, 1, 'System')"#,
            )
            .bind(new_run_id)
            .bind(project_id)
            .bind(pipeline_id)
            .bind(run_id_trimmed)
            .bind(&final_state)
            .bind(started_at)
            .bind(ended_at)
            .bind(duration_secs)
            .bind(&stored_error)
            .bind(meta.scheduled_at)
            .bind(meta.attempt_number)
            .bind(&stored_trace_id)
            .bind(Value::Array(
                merged_inputs.into_iter().map(Value::String).collect(),
            ))
            .bind(Value::Array(
                merged_outputs.into_iter().map(Value::String).collect(),
            ))
            .bind(Value::Array(
                merged_output_ids.into_iter().map(Value::String).collect(),
            ))
            .execute(&self.pool)
            .await?;
        }

        Ok(RecordedPipelineRun {
            is_new_run,
            was_final,
            final_state,
            started_at,
            ended_at,
            duration_in_seconds,
            duration_secs,
            stored_error,
        })
    }

    async fn update_pipeline_summary_and_metrics(
        &self,
        pipeline: &mut KeptPipeline,
        run: &NormalizedPipelineRun<'_>,
        recorded: RecordedPipelineRun,
        metric_rows: &mut Vec<Value>,
        retention_days: i64,
    ) -> Result<(), sqlx::Error> {
        let NormalizedPipelineRun {
            project_id,
            run_id_trimmed,
            state_upper,
            is_final,
            is_failed,
            event_time,
        } = *run;
        // Update pipeline's latest run summary, schedule learning, and circuit-breaker state.
        let is_latest = pipeline.last_run_started_at.is_none()
            || pipeline.last_run_id.as_deref() == Some(run_id_trimmed)
            || pipeline
                .last_run_started_at
                .is_some_and(|prev| recorded.started_at >= prev);
        let ends_now = is_final && !recorded.was_final;
        let expected_interval = if recorded.is_new_run {
            self.learn_expected_interval(pipeline.id).await?
        } else {
            None
        };
        let typical_duration = if ends_now && state_upper == "COMPLETE" {
            self.learn_typical_duration(pipeline.id).await?
        } else {
            None
        };
        let is_late_at_moved = is_latest || expected_interval.is_some();
        let late_at = data_pipeline_late_at(
            if is_latest {
                Some(recorded.started_at)
            } else {
                pipeline.last_run_started_at
            },
            expected_interval.or(pipeline.expected_run_interval_in_seconds),
        );
        let ends_circuit_breaker_stop = is_circuit_breaker_stop_ended_by(
            pipeline.circuit_breaker_stopped_at,
            recorded.started_at,
        );

        let run_count_delta: i32 = if recorded.is_new_run { 1 } else { 0 };
        let expected_interval_i32 = expected_interval.map(|v| i32::try_from(v).unwrap_or(i32::MAX));
        let typical_duration_i32 = typical_duration.map(|v| i32::try_from(v).unwrap_or(i32::MAX));
        let record_success = ends_now && state_upper == "COMPLETE";
        let record_failure = ends_now && is_failed;

        sqlx::query(
            r#"UPDATE "DataPipeline"
               SET "runCount" = COALESCE("runCount", 0) + $2,
                   "expectedRunIntervalInSeconds" = COALESCE($3, "expectedRunIntervalInSeconds"),
                   "lateAt" = CASE WHEN $4 THEN $5 ELSE "lateAt" END,
                   "typicalRunDurationInSeconds" = COALESCE($6, "typicalRunDurationInSeconds"),
                   "lastRunId" = CASE WHEN $7 THEN $8 ELSE "lastRunId" END,
                   "lastRunState" = CASE WHEN $7 THEN $9 ELSE "lastRunState" END,
                   "lastRunStartedAt" = CASE WHEN $7 THEN $10 ELSE "lastRunStartedAt" END,
                   "lastRunEndedAt" = CASE WHEN $7 THEN $11 ELSE "lastRunEndedAt" END,
                   "lastRunDurationInSeconds" = CASE WHEN $7 THEN $12 ELSE "lastRunDurationInSeconds" END,
                   "lastSuccessAt" = CASE WHEN $13 THEN $14 ELSE "lastSuccessAt" END,
                   "lastFailureAt" = CASE WHEN $15 THEN $14 ELSE "lastFailureAt" END,
                   "lastErrorMessage" = CASE WHEN $15 THEN $16 ELSE "lastErrorMessage" END,
                   "circuitBreakerStoppedAt" = CASE WHEN $17 THEN NULL ELSE "circuitBreakerStoppedAt" END,
                   "circuitBreakerReasons" = CASE WHEN $17 THEN NULL ELSE "circuitBreakerReasons" END,
                   "updatedAt" = now(),
                   "version" = "version" + 1
               WHERE "_id" = $1"#,
        )
        .bind(pipeline.id)
        .bind(run_count_delta)
        .bind(expected_interval_i32)
        .bind(is_late_at_moved)
        .bind(late_at)
        .bind(typical_duration_i32)
        .bind(is_latest)
        .bind(run_id_trimmed)
        .bind(&recorded.final_state)
        .bind(recorded.started_at)
        .bind(recorded.ended_at)
        .bind(recorded.duration_secs)
        .bind(record_success)
        .bind(event_time)
        .bind(record_failure)
        .bind(&recorded.stored_error)
        .bind(ends_circuit_breaker_stop)
        .execute(&self.pool)
        .await?;

        // Emit pipeline run metrics once, as the run ends (against typical duration BEFORE this run).
        if ends_now {
            metric_rows.push(build_pipeline_metric_row(
                project_id,
                pipeline,
                PIPELINE_RUN_FAILED_METRIC,
                if is_failed { 1.0 } else { 0.0 },
                event_time,
                retention_days,
            ));
            if let Some(duration) = recorded
                .duration_in_seconds
                .filter(|_| state_upper != "RESCHEDULED")
            {
                metric_rows.push(build_pipeline_metric_row(
                    project_id,
                    pipeline,
                    PIPELINE_RUN_DURATION_METRIC,
                    duration as f64,
                    event_time,
                    retention_days,
                ));
                if let Some(ratio) =
                    duration_ratio(duration, pipeline.typical_run_duration_in_seconds)
                {
                    metric_rows.push(build_pipeline_metric_row(
                        project_id,
                        pipeline,
                        PIPELINE_RUN_DURATION_RATIO_METRIC,
                        ratio,
                        event_time,
                        retention_days,
                    ));
                }
            }
        }

        // Keep in-memory snapshot in sync for multi-event calls (e.g. START then COMPLETE).
        if recorded.is_new_run {
            pipeline.run_count = pipeline.run_count.saturating_add(1);
        }
        if let Some(interval) = expected_interval {
            pipeline.expected_run_interval_in_seconds = Some(interval);
        }
        if let Some(typical) = typical_duration {
            pipeline.typical_run_duration_in_seconds = Some(typical);
        }
        if is_latest {
            pipeline.last_run_id = Some(run_id_trimmed.to_string());
            pipeline.last_run_started_at = Some(recorded.started_at);
        }
        if ends_circuit_breaker_stop {
            pipeline.circuit_breaker_stopped_at = None;
        }

        Ok(())
    }

    /// The project's catalog as it is now (`OpenLineageIngest.readCatalog`), read once for an
    /// upload: its Data Observability stores that are not archived and whose collection found
    /// their database or host (`tableHealthTarget`), and the tables of the project that are not
    /// dropped - what an OpenLineage dataset or a dbt table is matched against - with each
    /// table's store, by its id.
    pub(super) async fn load_project_catalog(
        &self,
        project_id: &str,
    ) -> Result<ProjectCatalog, sqlx::Error> {
        let store_rows = sqlx::query(
            r#"SELECT "_id" AS id, "name" AS name, "kind" AS kind,
                      "tableHealthTarget" AS target
               FROM "DataStore"
               WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL
                 AND ("isArchived" IS NULL OR "isArchived" = FALSE)
                 AND "kind" = ANY($2)
               ORDER BY "createdAt" DESC
               LIMIT 1000"#,
        )
        .bind(project_id)
        .bind(&DATA_OBSERVABILITY_KINDS[..])
        .fetch_all(&self.pool)
        .await?;

        let mut stores: Vec<UsageStore> = Vec::new();
        // Each store's name and kind, for its tables' check metric rows.
        let mut store_names: HashMap<Uuid, (String, String)> = HashMap::new();
        for row in store_rows {
            let target: Option<Value> = row.try_get("target")?;
            let Some((database_name, host)) = read_table_health_target(target.as_ref()) else {
                continue;
            };
            let id: Uuid = row.try_get("id")?;
            let Some(kind) = row
                .try_get::<Option<String>, _>("kind")?
                .filter(|kind| !kind.is_empty())
            else {
                continue;
            };
            let name: Option<String> = row.try_get("name")?;
            store_names.insert(id, (name.unwrap_or_default(), kind.clone()));
            stores.push(UsageStore {
                id,
                kind,
                database_name,
                server_address: host,
            });
        }
        if stores.is_empty() {
            return Ok(ProjectCatalog::default());
        }

        let asset_rows = sqlx::query(
            r#"SELECT "_id" AS id, "dataStoreId" AS data_store_id, "schemaName" AS schema_name,
                      "name" AS name
               FROM "DataAsset"
               WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL
                 AND ("isDropped" IS NULL OR "isDropped" = FALSE)
               ORDER BY "createdAt" DESC
               LIMIT 50000"#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;

        let mut assets: Vec<UsageAsset> = Vec::new();
        let mut tables: HashMap<Uuid, CatalogTable> = HashMap::new();
        for row in asset_rows {
            let id: Uuid = row.try_get("id")?;
            let data_store_id: Option<Uuid> = row.try_get("data_store_id")?;
            let name: Option<String> = row.try_get("name")?;
            let (Some(data_store_id), Some(name)) =
                (data_store_id, name.filter(|name| !name.is_empty()))
            else {
                continue;
            };
            let schema_name = row
                .try_get::<Option<String>, _>("schema_name")?
                .unwrap_or_default();
            if let Some((store_name, store_kind)) = store_names.get(&data_store_id) {
                tables.insert(
                    id,
                    CatalogTable {
                        data_store_id,
                        schema_name: schema_name.clone(),
                        name: name.clone(),
                        store_name: store_name.clone(),
                        store_kind: store_kind.clone(),
                    },
                );
            }
            assets.push(UsageAsset {
                id,
                data_store_id,
                schema_name,
                name,
            });
        }
        Ok(ProjectCatalog {
            datasets: DatasetCatalog::new(stores, assets),
            tables,
        })
    }

    /// Keeps the edges that one pipeline drew, [`LINEAGE_EDGES_PER_WRITE`] a statement.
    pub(super) async fn upsert_lineage_edges(
        &self,
        project_id: &str,
        pipeline_id: Uuid,
        edges: &[PipelineEdge],
        at: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        for chunk in edges.chunks(LINEAGE_EDGES_PER_WRITE) {
            self.write_lineage_edges(project_id, pipeline_id, chunk, at)
                .await?;
        }
        Ok(())
    }

    /// Creates the edges that are new. One that is kept already takes the columns that it did
    /// not have, and its last sighting moves on, at most once in [`EDGE_SEEN_PRECISION`].
    async fn write_lineage_edges(
        &self,
        project_id: &str,
        pipeline_id: Uuid,
        edges: &[PipelineEdge],
        at: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        let keys: Vec<String> = edges.iter().map(|edge| edge.key(pipeline_id)).collect();
        let rows = sqlx::query(
            r#"SELECT "_id", "edgeKey", "lastSeenAt", "columnMappings"
               FROM "DataAssetLineage"
               WHERE "projectId" = $1::uuid AND "edgeKey" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&keys)
        .fetch_all(&self.pool)
        .await?;
        let mut kept: HashMap<String, (Uuid, DateTime<Utc>, Vec<ColumnMapping>)> = HashMap::new();
        for row in &rows {
            let columns: Option<Value> = row.try_get("columnMappings")?;
            let columns = columns.as_ref().map(read_column_mappings);
            kept.insert(
                row.try_get("edgeKey")?,
                (
                    row.try_get("_id")?,
                    row.try_get("lastSeenAt")?,
                    columns.unwrap_or_default(),
                ),
            );
        }

        let mut new_edges: Vec<(&PipelineEdge, &str)> = Vec::new();
        let mut seen_ids: Vec<Uuid> = Vec::new();
        let mut seen_columns: Vec<Option<Value>> = Vec::new();
        for (edge, key) in edges.iter().zip(&keys) {
            let Some((id, last_seen_at, columns)) = kept.get(key) else {
                new_edges.push((edge, key.as_str()));
                continue;
            };
            let merged = merge_column_mappings(columns, Some(&mappings_json(&edge.columns)));
            let has_new_columns = merged != *columns;
            if has_new_columns || at - *last_seen_at >= EDGE_SEEN_PRECISION {
                seen_ids.push(*id);
                seen_columns.push(has_new_columns.then(|| mappings_json(&merged)));
            }
        }

        if !new_edges.is_empty() {
            let upstreams: Vec<Option<Uuid>> =
                new_edges.iter().map(|(edge, _)| edge.upstream).collect();
            let downstreams: Vec<Uuid> =
                new_edges.iter().map(|(edge, _)| edge.downstream).collect();
            let new_keys: Vec<&str> = new_edges.iter().map(|(_, key)| *key).collect();
            let new_columns: Vec<Option<Value>> = new_edges
                .iter()
                .map(|(edge, _)| merge_column_mappings(&edge.columns, None))
                .map(|columns| (!columns.is_empty()).then(|| mappings_json(&columns)))
                .collect();
            sqlx::query(
                r#"INSERT INTO "DataAssetLineage"
                     ("projectId", "upstreamDataAssetId", "downstreamDataAssetId", "dataPipelineId",
                      "source", "edgeKey", "firstSeenAt", "lastSeenAt", "columnMappings", "version",
                      "createdByActorType")
                   SELECT $1::uuid, edge."upstream", edge."downstream", $2, 'Pipeline', edge."key",
                          $3, $3, edge."columns", 1, 'System'
                   FROM UNNEST($4::uuid[], $5::uuid[], $6::text[], $7::jsonb[])
                        AS edge("upstream", "downstream", "key", "columns")
                   ON CONFLICT ("projectId", "edgeKey") DO NOTHING"#,
            )
            .bind(project_id)
            .bind(pipeline_id)
            .bind(at)
            .bind(&upstreams)
            .bind(&downstreams)
            .bind(&new_keys)
            .bind(&new_columns)
            .execute(&self.pool)
            .await?;
        }
        if !seen_ids.is_empty() {
            sqlx::query(
                r#"UPDATE "DataAssetLineage" AS edge
                   SET "lastSeenAt" = GREATEST(edge."lastSeenAt", $1),
                       "columnMappings" = COALESCE(seen."columns", edge."columnMappings"),
                       "updatedAt" = now(),
                       "version" = edge."version" + 1
                   FROM UNNEST($2::uuid[], $3::jsonb[]) AS seen("id", "columns")
                   WHERE edge."_id" = seen."id""#,
            )
            .bind(at)
            .bind(&seen_ids)
            .bind(&seen_columns)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }
}

// ============================================================================
// Internal helpers
// ============================================================================

/// The first `max_chars` characters of `s`, without NUL, which PostgreSQL keeps in no text.
pub(super) fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().filter(|c| *c != '\0').take(max_chars).collect()
}

pub(super) fn read_json_text(val: Option<&Value>, max_chars: usize) -> Option<String> {
    match val {
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(truncate_chars(trimmed, max_chars))
            }
        }
        Some(Value::Number(n)) => Some(truncate_chars(&n.to_string(), max_chars)),
        _ => None,
    }
}

pub(super) fn is_final_run_state(state: &str) -> bool {
    matches!(state, "COMPLETE" | "FAIL" | "ABORT" | "RESCHEDULED")
}

pub(super) fn is_failed_run_state(state: &str) -> bool {
    matches!(state, "FAIL" | "ABORT")
}

pub(super) fn merge_dataset_labels(existing: Option<&Value>, incoming: &[String]) -> Vec<String> {
    let mut out: Vec<String> = existing
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    let mut seen: HashSet<String> = out.iter().cloned().collect();
    for label in incoming {
        if out.len() >= MAX_DATASETS_KEPT {
            break;
        }
        if seen.insert(label.clone()) {
            out.push(label.clone());
        }
    }
    out
}

pub(super) fn deterministic_run_id(raw: &str) -> String {
    if Uuid::parse_str(raw).is_ok() {
        return raw.to_ascii_lowercase();
    }
    let hex = sha256_hex(raw.as_bytes());
    let variant_nibble = u8::from_str_radix(&hex[16..17], 16).unwrap_or(0);
    let variant = format!("{:x}", (variant_nibble & 0x3) | 0x8);
    format!(
        "{}-{}-5{}-{}{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[13..16],
        variant,
        &hex[17..20],
        &hex[20..32]
    )
}

/// Maximum log session duration in minutes (`HOST_LOG_SESSION_MAX_DURATION_MINUTES`).
pub(super) const HOST_LOG_SESSION_MAX_DURATION_MINUTES: i64 = 240;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AndroidSessionTransition {
    pub(super) next_status: &'static str,
    pub(super) started_at: Option<DateTime<Utc>>,
    pub(super) ends_at: Option<DateTime<Utc>>,
    pub(super) ended_at: Option<DateTime<Utc>>,
}

/// Active `HostLogSessionStatus` rank matching Node's `HostLogSession.ts` progression order:
/// `Requested -> AwaitingApproval -> Starting -> Collecting`.
pub(super) fn active_host_log_session_rank(status: &str) -> Option<u8> {
    match status {
        "Requested" => Some(0),
        "AwaitingApproval" => Some(1),
        "Starting" => Some(2),
        "Collecting" => Some(3),
        _ => None,
    }
}

/// Canonical terminal statuses that an Android device may report (`HostLogSession.ts`).
/// (`Cancelled` is server/operator-only and never accepted from a device report.)
pub(super) fn device_terminal_host_log_session_status(status: &str) -> Option<&'static str> {
    match status {
        "Declined" => Some("Declined"),
        "Ended" => Some("Ended"),
        "Expired" => Some("Expired"),
        "Unavailable" => Some("Unavailable"),
        _ => None,
    }
}

/// Validates and computes a legal state transition from a device report on `HostLogSession`,
/// matching Node's `HostLogSessionUtil.canDeviceMove` and `AndroidAgentLogSessions.ts`.
pub(super) fn android_session_transition(
    current: &str,
    reported: &str,
    duration_minutes: i32,
    existing_started: Option<DateTime<Utc>>,
    reported_started_at: Option<DateTime<Utc>>,
    reported_ends_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<AndroidSessionTransition> {
    let cur_rank = active_host_log_session_rank(current)?;
    if current == reported {
        return None;
    }

    let dur = i64::from(duration_minutes).clamp(1, HOST_LOG_SESSION_MAX_DURATION_MINUTES);
    let max_window = ChronoDuration::minutes(HOST_LOG_SESSION_MAX_DURATION_MINUTES);

    if let Some(terminal) = device_terminal_host_log_session_status(reported) {
        return Some(AndroidSessionTransition {
            next_status: terminal,
            started_at: None,
            ends_at: None,
            ended_at: Some(now),
        });
    }

    let next_rank = active_host_log_session_rank(reported)?;
    // Device may only advance strictly forward among active states (never back to Requested).
    if next_rank <= cur_rank {
        return None;
    }

    let next_status = match reported {
        "AwaitingApproval" => "AwaitingApproval",
        "Starting" => "Starting",
        "Collecting" => "Collecting",
        _ => return None,
    };

    let (started_at, ends_at) = match next_status {
        "Collecting" => {
            let start = existing_started.or(reported_started_at).unwrap_or(now);
            let default_end = start + ChronoDuration::minutes(dur);
            let end = reported_ends_at
                .map(|e| e.clamp(start, start + max_window))
                .unwrap_or(default_end);
            (Some(start), Some(end))
        }
        "Starting" => {
            let start = existing_started.or(reported_started_at);
            let end = start.and_then(|s| reported_ends_at.map(|e| e.clamp(s, s + max_window)));
            (start, end)
        }
        _ => (None, None),
    };

    Some(AndroidSessionTransition {
        next_status,
        started_at,
        ends_at,
        ended_at: None,
    })
}

/// A watched table of one of the project's Data Observability stores (Node's
/// `UsageAsset`, with its store's name and kind for a check metric's row).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CatalogTable {
    /// Its store.
    pub(super) data_store_id: Uuid,
    /// Its schema, empty for none.
    pub(super) schema_name: String,
    /// Its name.
    pub(super) name: String,
    /// Its store's name.
    pub(super) store_name: String,
    /// Its store's kind.
    pub(super) store_kind: String,
}

/// The project's watched tables as an upload is matched against them
/// (`ProjectCatalog`): its stores and their tables, and each table by id.
#[derive(Debug, Default)]
pub(super) struct ProjectCatalog {
    /// What a dataset is matched against.
    pub(super) datasets: DatasetCatalog,
    /// Each table by id, with its store.
    pub(super) tables: HashMap<Uuid, CatalogTable>,
}

/// What an upload's tests left: how many are on watched tables, how many
/// results were kept, and the metric rows of the values they read.
#[derive(Debug, Default)]
pub(super) struct DbtTestsRecorded {
    /// The tests of watched tables (`matchedTests`).
    pub(super) matched: usize,
    /// The results kept (`testResults`).
    pub(super) results: usize,
    /// The `oneuptime.data.check.value` rows of the results that read a value.
    pub(super) metric_rows: Vec<Value>,
}

/// A dbt test's check as an upload reads and keeps it (`DbtIngest.recordTests`' select).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct DbtTestCheck {
    /// The check.
    id: Uuid,
    /// Its table.
    data_asset_id: Option<Uuid>,
    /// Its name.
    name: Option<String>,
    /// Its description.
    description: Option<String>,
    /// Its column.
    column_name: Option<String>,
    /// Its accepted values.
    accepted_values: Option<Value>,
    /// Its compiled SQL.
    custom_sql: Option<String>,
    /// Whether it is on: a test turned off keeps no result.
    is_enabled: Option<bool>,
}

/// The longest message a check keeps of its last run: its column's length.
pub(super) const MAX_LAST_RUN_MESSAGE_LENGTH: usize = 500;

/// `text` as a check keeps it: `None` for an empty one (`existing.x || null`).
pub(super) fn kept_text(text: Option<&String>) -> Option<&str> {
    text.map(String::as_str).filter(|text| !text.is_empty())
}

/// The most dbt nodes written in one statement (`DBT_NODES_PER_WRITE`).
pub(super) const DBT_NODES_PER_WRITE: usize = 1000;
/// The most lineage edges kept of one upload (`MAX_DBT_LINEAGE_EDGES`).
pub(super) const MAX_DBT_LINEAGE_EDGES: usize = 10_000;
/// The lineage edges that one statement writes.
pub(super) const LINEAGE_EDGES_PER_WRITE: usize = 1000;
/// How exactly an edge's last sighting is kept: a pipeline does not write all of its edges each
/// time that it runs.
const EDGE_SEEN_PRECISION: ChronoDuration = ChronoDuration::hours(1);

/// An edge of the lineage map that a pipeline drew.
#[derive(Debug, Clone)]
pub(super) struct PipelineEdge {
    /// The table that the pipeline read; none for the edge that says only what it writes.
    pub(super) upstream: Option<Uuid>,
    /// The table that it wrote.
    pub(super) downstream: Uuid,
    /// Which column of the one fed which of the other, where that was said.
    pub(super) columns: Vec<ColumnMapping>,
}

impl PipelineEdge {
    /// What the edge is kept by, once in a project (`getPipelineEdgeKey`).
    fn key(&self, pipeline_id: Uuid) -> String {
        let downstream = self.downstream;
        match self.upstream {
            Some(upstream) => format!("{upstream}:{downstream}:{pipeline_id}"),
            None => format!("writes:{downstream}:{pipeline_id}"),
        }
    }
}

/// A watched table's dbt node, and dbt's description of it where none is written.
#[derive(Debug)]
pub(super) struct DbtNodeWrite<'a> {
    /// The node, by unique id.
    unique_id: &'a str,
    /// Its table.
    asset_id: Uuid,
    /// `DataAsset.dbtNode`.
    node: Value,
    /// `DataAsset.description`, when it is to be written.
    description: Option<String>,
}

impl PgSecondaryFeedStore {
    /// `DbtIngest.recordTables`: each matched table's dbt node, dbt's description of it where
    /// none is written, and then the lineage dbt says each model, seed and snapshot is built
    /// from. A table or an edge that cannot be written is said, and the upload goes on.
    pub(super) async fn record_dbt_tables(
        &self,
        input: &DbtTablesRecordInput<'_>,
    ) -> Result<(), sqlx::Error> {
        let DbtTablesRecordInput {
            project_id,
            manifest,
            matched,
            matched_by_uid,
            pipeline_id,
            now,
            ..
        } = *input;
        let mut seen: HashSet<Uuid> = HashSet::new();
        let ids: Vec<Uuid> = matched
            .iter()
            .map(|(_, asset_id)| *asset_id)
            .filter(|asset_id| seen.insert(*asset_id))
            .collect();
        // A description a person wrote stands: dbt's fills only an empty one.
        let mut described: HashSet<Uuid> = HashSet::new();
        for chunk in ids.chunks(500) {
            let rows: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT "_id" FROM "DataAsset"
                   WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL
                     AND "description" IS NOT NULL AND "description" <> ''"#,
            )
            .bind(project_id)
            .bind(chunk)
            .fetch_all(&self.pool)
            .await?;
            described.extend(rows);
        }

        let written = self.write_dbt_nodes(input, &mut described).await;

        // The upload's lineage, kept once its tables are written. A source is read by the
        // project, never written by it.
        let mut edges: Vec<(Option<Uuid>, Uuid, &str)> = Vec::new();
        for (unique_id, asset_id) in matched {
            let Some(table) = manifest.tables.get(unique_id) else {
                continue;
            };
            if !written.contains(unique_id.as_str())
                || !matches!(table.resource_type.as_str(), "model" | "seed" | "snapshot")
            {
                continue;
            }
            let mut upstreams: Vec<Option<Uuid>> = vec![None];
            for dependency in &table.depends_on {
                if let Some(&upstream) = matched_by_uid.get(dependency) {
                    if upstream != *asset_id {
                        upstreams.push(Some(upstream));
                    }
                }
            }
            for upstream in upstreams {
                if edges.len() >= MAX_DBT_LINEAGE_EDGES {
                    break;
                }
                edges.push((upstream, *asset_id, unique_id.as_str()));
            }
        }
        let project = project_id.to_string();
        for chunk in edges.chunks(LINEAGE_EDGES_PER_WRITE) {
            let drawn: Vec<PipelineEdge> = chunk
                .iter()
                .map(|(upstream, downstream, _)| PipelineEdge {
                    upstream: *upstream,
                    downstream: *downstream,
                    columns: Vec::new(),
                })
                .collect();
            if let Err(error) = self
                .upsert_lineage_edges(&project, pipeline_id, &drawn, now)
                .await
            {
                let mut tables: Vec<&str> = Vec::new();
                for (_, _, table) in chunk {
                    if !tables.contains(table) {
                        tables.push(table);
                    }
                }
                tracing::error!(
                    "Data Observability: could not record the lineage of {} dbt node(s) of project {project_id}, among them {}: {error}",
                    tables.len(),
                    tables.iter().take(5).copied().collect::<Vec<_>>().join(", ")
                );
            }
        }
        Ok(())
    }

    /// `DbtIngest.writeNodes`: each matched table's dbt node, and dbt's description where none
    /// is written (`described`, which this adds each table it writes to), up to
    /// [`DBT_NODES_PER_WRITE`] tables a statement, in the order they matched. A statement holds
    /// a table once: two of dbt's nodes matched to one table - a model, and a source over what
    /// it builds - are written one after the other, the later's node kept and only the first's
    /// description. A statement that fails is written again a table at a time, so only a table
    /// that cannot be written is not, and it is said. Answers the unique ids of the nodes
    /// written.
    pub(super) async fn write_dbt_nodes<'a>(
        &self,
        input: &DbtTablesRecordInput<'a>,
        described: &mut HashSet<Uuid>,
    ) -> HashSet<&'a str> {
        let DbtTablesRecordInput {
            project_id,
            manifest,
            project_name,
            matched,
            results,
            now,
            ..
        } = *input;
        let mut chunks: Vec<Vec<(&'a str, Uuid)>> = Vec::new();
        let mut tables_of_chunk: HashSet<Uuid> = HashSet::new();
        for (unique_id, asset_id) in matched {
            match chunks.last_mut() {
                Some(chunk)
                    if chunk.len() < DBT_NODES_PER_WRITE && !tables_of_chunk.contains(asset_id) =>
                {
                    chunk.push((unique_id.as_str(), *asset_id));
                    tables_of_chunk.insert(*asset_id);
                }
                _ => {
                    chunks.push(vec![(unique_id.as_str(), *asset_id)]);
                    tables_of_chunk = HashSet::from([*asset_id]);
                }
            }
        }

        let mut written: HashSet<&'a str> = HashSet::new();
        for chunk in chunks {
            // What each table is written, as the chunks before it left `described`.
            let writes: Vec<DbtNodeWrite<'a>> = chunk
                .into_iter()
                .filter_map(|(unique_id, asset_id)| {
                    let table = manifest.tables.get(unique_id)?;
                    Some(DbtNodeWrite {
                        unique_id,
                        asset_id,
                        node: dbt_node_json(
                            table,
                            project_name,
                            results.get(unique_id).copied(),
                            now,
                        ),
                        description: table
                            .description
                            .clone()
                            .filter(|_| !described.contains(&asset_id)),
                    })
                })
                .collect();
            if writes.is_empty() {
                continue;
            }
            match self.update_dbt_nodes(project_id, &writes).await {
                Ok(()) => {
                    for write in &writes {
                        described.insert(write.asset_id);
                        written.insert(write.unique_id);
                    }
                    continue;
                }
                Err(error) => tracing::debug!(
                    "Data Observability: could not record {} dbt node(s) of project {project_id} in one write, so each is written alone: {error}",
                    writes.len()
                ),
            }
            for write in &writes {
                match self
                    .update_dbt_nodes(project_id, std::slice::from_ref(write))
                    .await
                {
                    Ok(()) => {
                        described.insert(write.asset_id);
                        written.insert(write.unique_id);
                    }
                    Err(error) => tracing::error!(
                        "Data Observability: could not record dbt node {} of project {project_id}: {error}",
                        write.unique_id
                    ),
                }
            }
        }
        written
    }

    /// Writes each table's dbt node, and its description where one is given, in one statement.
    pub(super) async fn update_dbt_nodes(
        &self,
        project_id: Uuid,
        writes: &[DbtNodeWrite<'_>],
    ) -> Result<(), sqlx::Error> {
        let ids: Vec<Uuid> = writes.iter().map(|write| write.asset_id).collect();
        let nodes: Vec<Value> = writes.iter().map(|write| write.node.clone()).collect();
        let descriptions: Vec<Option<String>> = writes
            .iter()
            .map(|write| write.description.clone())
            .collect();
        sqlx::query(
            r#"UPDATE "DataAsset" AS asset
               SET "dbtNode" = written.node,
                   "description" = COALESCE(written.description, asset."description"),
                   "updatedAt" = now(),
                   "version" = asset."version" + 1
               FROM UNNEST($2::uuid[], $3::jsonb[], $4::text[]) AS written(id, node, description)
               WHERE asset."_id" = written.id AND asset."projectId" = $1"#,
        )
        .bind(project_id)
        .bind(ids)
        .bind(nodes)
        .bind(descriptions)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// `DbtIngest.recordTests`: each test of a watched table made or kept a
    /// check of type `dbt Test`, then each result recorded on its check.
    pub(super) async fn record_dbt_tests(
        &self,
        project_id: Uuid,
        manifest: Option<&DbtManifestRead>,
        run_results: Option<&DbtRunResults>,
        matched: &HashMap<String, Uuid>,
        catalog: &ProjectCatalog,
        now: DateTime<Utc>,
    ) -> Result<DbtTestsRecorded, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT "_id", "externalId", "dataAssetId", "name", "description", "columnName",
                      "acceptedValues", "customSql", "isEnabled"
               FROM "DataCheck"
               WHERE "projectId" = $1 AND "checkType" = $2 AND "deletedAt" IS NULL
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(DBT_TEST_CHECK_TYPE)
        .bind(i64::try_from(MAX_DBT_NODES).unwrap_or(i64::MAX))
        .fetch_all(&self.pool)
        .await?;
        let mut by_test: HashMap<String, DbtTestCheck> = HashMap::new();
        for row in rows {
            let external_id: Option<String> = row.try_get("externalId")?;
            let Some(external_id) = external_id.filter(|id| !id.is_empty()) else {
                continue;
            };
            by_test.insert(
                external_id,
                DbtTestCheck {
                    id: row.try_get("_id")?,
                    data_asset_id: row.try_get("dataAssetId")?,
                    name: row.try_get("name")?,
                    description: row.try_get("description")?,
                    column_name: row.try_get("columnName")?,
                    accepted_values: row.try_get("acceptedValues")?,
                    custom_sql: row.try_get("customSql")?,
                    is_enabled: row.try_get("isEnabled")?,
                },
            );
        }

        let mut recorded = DbtTestsRecorded::default();
        for test in manifest.map_or(&[][..], |manifest| manifest.tests.as_slice()) {
            let Some((asset_id, table)) = test
                .attached_node
                .as_ref()
                .and_then(|node| matched.get(node))
                .and_then(|asset_id| Some((*asset_id, catalog.tables.get(asset_id)?)))
            else {
                continue;
            };
            recorded.matched += 1;
            let kept = self
                .upsert_dbt_test_check(
                    project_id,
                    test,
                    asset_id,
                    table,
                    by_test.get(&test.unique_id),
                    now,
                )
                .await;
            match kept {
                Ok(check) => {
                    by_test.insert(test.unique_id.clone(), check);
                }
                Err(error) => {
                    tracing::error!(
                        "Data Observability: could not record dbt test {} of project {project_id}: {error}",
                        test.unique_id
                    );
                }
            }
        }

        if let Some(run_results) = run_results {
            self.record_dbt_test_results(
                project_id,
                run_results,
                &by_test,
                catalog,
                now,
                &mut recorded,
            )
            .await;
        }
        Ok(recorded)
    }

    /// `DbtIngest.upsertTestCheck`: the test's check made, or kept up to date
    /// with what dbt says of the test - never with what a person set.
    pub(super) async fn upsert_dbt_test_check(
        &self,
        project_id: Uuid,
        test: &DbtTest,
        asset_id: Uuid,
        table: &CatalogTable,
        existing: Option<&DbtTestCheck>,
        now: DateTime<Utc>,
    ) -> Result<DbtTestCheck, sqlx::Error> {
        let fields = dbt_test_check_fields(test);
        let accepted_values = fields
            .accepted_values
            .as_ref()
            .map(|values| Value::Array(values.iter().cloned().map(Value::String).collect()));
        let kept = DbtTestCheck {
            id: existing.map_or_else(Uuid::new_v4, |check| check.id),
            data_asset_id: Some(asset_id),
            name: Some(fields.name.clone()),
            description: fields.description.clone(),
            column_name: fields.column_name.clone(),
            accepted_values: accepted_values.clone(),
            custom_sql: fields.custom_sql.clone(),
            is_enabled: existing.map_or(Some(true), |check| check.is_enabled),
        };

        if let Some(existing) = existing {
            let changed = existing.data_asset_id != Some(asset_id)
                || existing.name.as_deref() != Some(fields.name.as_str())
                || kept_text(existing.description.as_ref()) != fields.description.as_deref()
                || kept_text(existing.column_name.as_ref()) != fields.column_name.as_deref()
                || kept_text(existing.custom_sql.as_ref()) != fields.custom_sql.as_deref()
                || existing.accepted_values.clone().unwrap_or(Value::Null)
                    != accepted_values.clone().unwrap_or(Value::Null);
            if changed {
                sqlx::query(
                    r#"UPDATE "DataCheck"
                       SET "name" = $2, "description" = $3, "columnName" = $4,
                           "acceptedValues" = $5, "customSql" = $6,
                           "dataAssetId" = $7, "dataStoreId" = $8,
                           "updatedAt" = now(), "version" = COALESCE("version", 0) + 1
                       WHERE "_id" = $1"#,
                )
                .bind(existing.id)
                .bind(&fields.name)
                .bind(&fields.description)
                .bind(&fields.column_name)
                .bind(&accepted_values)
                .bind(&fields.custom_sql)
                .bind(asset_id)
                .bind(table.data_store_id)
                .execute(&self.pool)
                .await?;
            }
            return Ok(kept);
        }

        // `DataCheckService.create` as OneUptime: in its table's store, run at the
        // store's next collection, and waiting before its first result (#6554).
        let waiting = DataCheckHealth::Waiting;
        sqlx::query(
            r#"INSERT INTO "DataCheck"
                 ("_id", "projectId", "dataAssetId", "dataStoreId", "checkType", "externalId", "name",
                  "intervalInMinutes", "isEnabled", "isManagedByFile", "description", "columnName",
                  "acceptedValues", "customSql", "nextRunAt", "health", "healthRank",
                  "createdAt", "updatedAt", "version", "createdByActorType")
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, TRUE, FALSE, $9, $10, $11, $12, $13, $14, $15,
                       now(), now(), 1, 'System')"#,
        )
        .bind(kept.id)
        .bind(project_id)
        .bind(asset_id)
        .bind(table.data_store_id)
        .bind(DBT_TEST_CHECK_TYPE)
        .bind(&test.unique_id)
        .bind(&fields.name)
        .bind(DBT_TEST_INTERVAL_IN_MINUTES)
        .bind(&fields.description)
        .bind(&fields.column_name)
        .bind(&accepted_values)
        .bind(&fields.custom_sql)
        .bind(now)
        .bind(waiting.as_str())
        .bind(waiting.rank())
        .execute(&self.pool)
        .await?;
        announce_insert("DataCheck", &[kept.id]).await;
        Ok(kept)
    }

    /// `DbtIngest.recordTestResults`: each result of a test with a check that
    /// is on, kept on the check as its last run - its status, message and the
    /// rows it found failing - with the value as a metric row when its table's
    /// store is known; then the checks' health. A result that cannot be kept is
    /// logged, and the others are kept.
    pub(super) async fn record_dbt_test_results(
        &self,
        project_id: Uuid,
        run_results: &DbtRunResults,
        by_test: &HashMap<String, DbtTestCheck>,
        catalog: &ProjectCatalog,
        now: DateTime<Utc>,
        recorded: &mut DbtTestsRecorded,
    ) {
        let retention_days = MonitorMetricRetention::shared()
            .retention_days(&self.pool, now)
            .await;
        let mut recorded_ids: Vec<Uuid> = Vec::new();
        for result in &run_results.results {
            let Some(check) = by_test.get(&result.unique_id) else {
                continue;
            };
            // A test that did not run keeps its last result; one turned off keeps none.
            let Some(status) = dbt_test_run_status(result.status) else {
                continue;
            };
            if check.is_enabled == Some(false) {
                continue;
            }
            let value = dbt_test_value(result);
            let ran_at = result.completed_at.unwrap_or(run_results.generated_at);
            let message = result
                .message
                .as_deref()
                .map(|message| truncate_chars(message, MAX_LAST_RUN_MESSAGE_LENGTH));
            let written = sqlx::query(
                r#"UPDATE "DataCheck"
                   SET "lastRunAt" = $2, "lastRunStatus" = $3, "lastRunMessage" = $4,
                       "lastValue" = COALESCE($5::numeric, "lastValue"),
                       "updatedAt" = now(), "version" = COALESCE("version", 0) + 1
                   WHERE "_id" = $1"#,
            )
            .bind(check.id)
            .bind(ran_at)
            .bind(status)
            .bind(&message)
            .bind(value)
            .execute(&self.pool)
            .await;
            if let Err(error) = written {
                tracing::error!(
                    "Data Observability: could not record the result of dbt test {}: {error}",
                    result.unique_id
                );
                continue;
            }
            recorded.results += 1;
            recorded_ids.push(check.id);

            let Some((value, asset_id)) = value.zip(check.data_asset_id) else {
                continue;
            };
            let Some(table) = catalog.tables.get(&asset_id) else {
                continue;
            };
            recorded
                .metric_rows
                .push(build_check_metric_row(&CheckMetricValue {
                    project_id,
                    store_id: table.data_store_id,
                    store_name: &table.store_name,
                    store_kind: &table.store_kind,
                    table_id: asset_id,
                    schema_name: &table.schema_name,
                    table_name: &table.name,
                    check_id: check.id,
                    check_name: check.name.as_deref().unwrap_or(""),
                    check_type: DBT_TEST_CHECK_TYPE,
                    segment: None,
                    value,
                    collected_at: ran_at,
                    retention_days,
                }));
        }
        // dbt's verdict on each test, kept on its check for Checks' order (#6554).
        refresh_checks(&self.pool, &recorded_ids, Some(project_id)).await;
    }
}
