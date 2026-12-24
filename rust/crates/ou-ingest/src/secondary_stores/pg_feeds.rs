use super::*;

#[async_trait]
impl SecondaryFeedStore for PgSecondaryFeedStore {
    async fn record_openlineage(
        &self,
        project_id: &str,
        events: &[Value],
    ) -> Result<PipelineIngestOutcome, FeedStoreError> {
        let now = Utc::now();
        let catalog = self.load_project_catalog(project_id).await?;
        let retention_days = MonitorMetricRetention::shared()
            .retention_days(&self.pool, now)
            .await;

        // Sort events chronologically after clamping skewed producer clocks: START before COMPLETE.
        let mut ordered: Vec<(DateTime<Utc>, &Value)> = events
            .iter()
            .map(|ev| (clamp_event_time(ev.get("eventTime"), now), ev))
            .collect();
        ordered.sort_by_key(|(at, _)| at.timestamp_millis());

        let mut accepted = 0usize;
        let mut metric_rows = Vec::new();

        for (event_time, ev) in ordered {
            let Some(job) = ev.get("job").and_then(Value::as_object) else {
                continue;
            };
            let Some(job_namespace) = job
                .get("namespace")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Some(job_name) = job
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };

            let input_datasets = extract_openlineage_datasets(ev.get("inputs"));
            let output_datasets = extract_openlineage_datasets(ev.get("outputs"));
            let input_labels: Vec<String> = input_datasets
                .iter()
                .map(|(ns, name)| format!("{ns}/{name}"))
                .collect();
            let output_labels: Vec<String> = output_datasets
                .iter()
                .map(|(ns, name)| format!("{ns}/{name}"))
                .collect();

            let mut pipeline = self
                .upsert_pipeline(
                    project_id,
                    job_namespace,
                    job_name,
                    &input_labels,
                    &output_labels,
                    event_time,
                )
                .await?;

            let input_asset_ids = match_datasets(&input_datasets, &catalog.datasets);
            let output_asset_ids = match_datasets(&output_datasets, &catalog.datasets);

            if let Some(run_id) = ev
                .get("run")
                .and_then(|r| r.get("runId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let event_type = ev
                    .get("eventType")
                    .and_then(Value::as_str)
                    .unwrap_or("OTHER");
                let facets = ev
                    .get("run")
                    .and_then(|r| r.get("facets"))
                    .and_then(Value::as_object);
                let error_message = facets
                    .and_then(|f| f.get("errorMessage"))
                    .and_then(|em| em.get("message"))
                    .and_then(Value::as_str);
                let scheduled_at = read_openlineage_scheduled_at(facets, event_time);
                let attempt_number = read_openlineage_attempt_number(facets);
                let trace_id = read_openlineage_trace_id(ev, facets);

                self.record_pipeline_run(
                    &mut pipeline,
                    &PipelineRunRecordInput {
                        project_id,
                        run_id,
                        event_state: event_type,
                        event_time,
                        meta: PipelineRunMeta {
                            error_message,
                            scheduled_at,
                            attempt_number,
                            trace_id: trace_id.as_deref(),
                        },
                        inputs: &input_labels,
                        outputs: &output_labels,
                        output_asset_ids: &output_asset_ids,
                        retention_days,
                    },
                    &mut metric_rows,
                )
                .await?;
            }

            // Upsert DataAssetLineage edges for matched watched tables.
            for &out_id in &output_asset_ids {
                self.upsert_lineage_edge(project_id, pipeline.id, None, out_id, event_time)
                    .await?;
                for &in_id in &input_asset_ids {
                    if in_id != out_id {
                        self.upsert_lineage_edge(
                            project_id,
                            pipeline.id,
                            Some(in_id),
                            out_id,
                            event_time,
                        )
                        .await?;
                    }
                }
            }

            accepted += 1;
        }

        Ok(PipelineIngestOutcome {
            accepted,
            metric_rows,
        })
    }

    async fn record_dbt_artifacts(
        &self,
        project_id: &str,
        project_name: Option<&str>,
        manifest: Option<&Map<String, Value>>,
        node_order: &DbtNodeOrder,
        run_results: Option<&Map<String, Value>>,
    ) -> Result<DbtIngestOutcome, FeedStoreError> {
        let now = Utc::now();
        let manifest_read = manifest.map(|manifest| read_dbt_manifest(manifest, node_order));
        let run_results_read = run_results.and_then(|results| read_dbt_run_results(results, now));
        // `DbtIngest.ingest`: an upload names its project, by its manifest or by itself.
        let Some(pipeline_name) = manifest_read
            .as_ref()
            .and_then(|read| read.project_name.clone())
            .or_else(|| {
                project_name
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
        else {
            return Err(FeedStoreError::BadData(
                "Name the dbt project: send its manifest, or the project's name.".to_string(),
            ));
        };
        let project_uuid = Uuid::parse_str(project_id).map_err(|_| {
            FeedStoreError::BadData("Invalid request - projectId not found in request.".to_string())
        })?;
        let pipeline_name = pipeline_name.as_str();
        // Read as it is now, once for the whole upload.
        let catalog = self.load_project_catalog(project_id).await?;
        let retention_days = MonitorMetricRetention::shared()
            .retention_days(&self.pool, now)
            .await;
        let mut run_state: Option<&str> = None;
        let mut pipeline = self
            .upsert_pipeline(project_id, "dbt", pipeline_name, &[], &[], now)
            .await?;
        let mut pipeline_metric_rows = Vec::new();

        // The invocation as the run of the project's pipeline: its start, and its end
        // (`getDbtInvocationEvents`), for run results with dbt's invocation id.
        if let Some(results) = run_results_read.as_ref() {
            if let Some(invocation_id) = results.invocation_id.as_deref() {
                let outcome = dbt_invocation_outcome(results);
                self.record_pipeline_run(
                    &mut pipeline,
                    &PipelineRunRecordInput {
                        project_id,
                        run_id: invocation_id,
                        event_state: "START",
                        event_time: outcome.started_at,
                        meta: PipelineRunMeta::default(),
                        inputs: &[],
                        outputs: &[],
                        output_asset_ids: &[],
                        retention_days,
                    },
                    &mut pipeline_metric_rows,
                )
                .await?;
                self.record_pipeline_run(
                    &mut pipeline,
                    &PipelineRunRecordInput {
                        project_id,
                        run_id: invocation_id,
                        event_state: outcome.state,
                        event_time: outcome.ended_at,
                        meta: PipelineRunMeta {
                            error_message: outcome.error_message.as_deref(),
                            ..PipelineRunMeta::default()
                        },
                        inputs: &[],
                        outputs: &[],
                        output_asset_ids: &[],
                        retention_days,
                    },
                    &mut pipeline_metric_rows,
                )
                .await?;
                run_state = Some(outcome.state);
            }
        }

        // How each node last went, by its unique id: the last result of it.
        let results: HashMap<&str, &DbtNodeResult> = run_results_read
            .as_ref()
            .map(|read| {
                read.results
                    .iter()
                    .map(|result| (result.unique_id.as_str(), result))
                    .collect()
            })
            .unwrap_or_default();

        // Each table dbt names that is a watched one (`DbtIngest.matchTable`), in the
        // manifest's order: the store its adapter and database name, then its table.
        let mut matched: Vec<(String, Uuid)> = Vec::new();
        if let Some(read) = manifest_read.as_ref() {
            for table in read.tables.iter() {
                let asset = dbt_dataset(
                    read.adapter_type.as_deref(),
                    table.database.as_deref(),
                    table.schema.as_deref(),
                    &table.relation,
                )
                .and_then(|(namespace, name)| catalog.datasets.match_dataset(&namespace, &name));
                if let Some(asset) = asset {
                    matched.push((table.unique_id.clone(), asset.id));
                }
            }
        }
        let matched_by_uid: HashMap<String, Uuid> = matched.iter().cloned().collect();
        if let Some(read) = manifest_read.as_ref() {
            self.record_dbt_tables(&DbtTablesRecordInput {
                project_id: project_uuid,
                manifest: read,
                project_name: pipeline_name,
                matched: &matched,
                matched_by_uid: &matched_by_uid,
                results: &results,
                pipeline_id: pipeline.id,
                now,
            })
            .await?;
        }

        // Each test of a watched table is a check of type dbt Test, and each result its run.
        let tests = self
            .record_dbt_tests(
                project_uuid,
                manifest_read.as_ref(),
                run_results_read.as_ref(),
                &matched_by_uid,
                &catalog,
                now,
            )
            .await?;

        // `DbtIngestSummary`.
        Ok(DbtIngestOutcome {
            summary: json!({
                "projectName": pipeline_name,
                "tables": manifest_read.as_ref().map_or(0, |read| read.tables.len()),
                "matchedTables": matched_by_uid.len(),
                "tests": manifest_read.as_ref().map_or(0, |read| read.tests.len()),
                "matchedTests": tests.matched,
                "testResults": tests.results,
                "run": run_state,
            }),
            metric_rows: tests.metric_rows,
            pipeline_metric_rows,
        })
    }

    async fn record_fivetran_webhook(
        &self,
        project_id: &str,
        payload: &Value,
    ) -> Result<PipelineIngestOutcome, FeedStoreError> {
        let now = Utc::now();
        let event = payload
            .get("event")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_default();
        if event != "sync_start" && event != "sync_end" {
            // Non-sync events (e.g. webhook test ping, connector_created) are accepted no-ops.
            return Ok(PipelineIngestOutcome::default());
        }

        let connector_id = read_json_text(
            payload
                .get("connector_id")
                .or_else(|| payload.get("connection_id")),
            200,
        );
        let connector_name = read_json_text(
            payload
                .get("connector_name")
                .or_else(|| payload.get("connection_name")),
            500,
        )
        .or_else(|| connector_id.clone());
        let destination_group_id = read_json_text(
            payload
                .get("destination_group_id")
                .or_else(|| payload.get("group_id")),
            200,
        );

        let (Some(connector_id), Some(connector_name), Some(group_id)) =
            (connector_id, connector_name, destination_group_id)
        else {
            return Ok(PipelineIngestOutcome::default());
        };

        let at = clamp_event_time(payload.get("created"), now);
        let retention_days = MonitorMetricRetention::shared()
            .retention_days(&self.pool, now)
            .await;

        let job_namespace = format!("fivetran://{group_id}");
        let mut pipeline = self
            .upsert_pipeline(project_id, &job_namespace, &connector_name, &[], &[], at)
            .await?;

        let raw_sync_id = read_json_text(payload.get("sync_id"), 200).unwrap_or_else(|| {
            format!(
                "fivetran:{connector_id}:{}",
                at.to_rfc3339_opts(SecondsFormat::Millis, true)
            )
        });
        let run_id = deterministic_run_id(&raw_sync_id);

        let data = payload.get("data");
        let (state, error_message): (&str, Option<String>) = if event == "sync_start" {
            ("START", None)
        } else {
            let status = data
                .and_then(|d| d.get("status"))
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_uppercase())
                .unwrap_or_default();
            let reason = data
                .and_then(|d| d.get("reason").or_else(|| d.get("message")))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            match status.as_str() {
                "SUCCESSFUL" => ("COMPLETE", None),
                "RESCHEDULED" => (
                    "RESCHEDULED",
                    Some(match reason {
                        Some(r) => format!("Rescheduled by Fivetran: {r}"),
                        None => "Rescheduled by Fivetran.".to_string(),
                    }),
                ),
                _ => (
                    "FAIL",
                    Some(match reason {
                        Some(r) => r.to_string(),
                        None => format!(
                            "Fivetran ended the sync {}.",
                            if status.is_empty() {
                                "with no status".to_string()
                            } else {
                                status.to_ascii_lowercase()
                            }
                        ),
                    }),
                ),
            }
        };

        // On `sync_end`, match watched tables in the connector's destination schema when
        // exactly one watched store holds that schema (`SyncWebhooks.findSchemaTables`).
        let output_asset_ids = if event == "sync_end" {
            let catalog = self.load_project_catalog(project_id).await?;
            find_schema_tables(&catalog, &connector_name)
        } else {
            Vec::new()
        };

        let mut metric_rows = Vec::new();
        self.record_pipeline_run(
            &mut pipeline,
            &PipelineRunRecordInput {
                project_id,
                run_id: &run_id,
                event_state: state,
                event_time: at,
                meta: PipelineRunMeta {
                    error_message: error_message.as_deref(),
                    ..PipelineRunMeta::default()
                },
                inputs: &[],
                outputs: &[],
                output_asset_ids: &output_asset_ids,
                retention_days,
            },
            &mut metric_rows,
        )
        .await?;

        for &out_id in &output_asset_ids {
            self.upsert_lineage_edge(project_id, pipeline.id, None, out_id, at)
                .await?;
        }

        Ok(PipelineIngestOutcome {
            accepted: 1,
            metric_rows,
        })
    }

    async fn record_airbyte_webhook(
        &self,
        project_id: &str,
        payload: &Value,
    ) -> Result<PipelineIngestOutcome, FeedStoreError> {
        let now = Utc::now();
        let data = payload.get("data").unwrap_or(payload);
        let workspace_id = read_json_text(
            data.get("workspace")
                .and_then(|w| w.get("id"))
                .or_else(|| data.get("workspaceId"))
                .or_else(|| data.get("workspace_id")),
            200,
        )
        .unwrap_or_else(|| "default".to_string());
        let connection_id = read_json_text(
            data.get("connection")
                .and_then(|c| c.get("id"))
                .or_else(|| data.get("connectionId"))
                .or_else(|| data.get("connection_id")),
            200,
        );
        let connection_name = read_json_text(
            data.get("connection")
                .and_then(|c| c.get("name"))
                .or_else(|| data.get("connectionName"))
                .or_else(|| data.get("connection_name")),
            500,
        )
        .or_else(|| connection_id.clone());
        let Some(connection_name) = connection_name else {
            return Ok(PipelineIngestOutcome::default());
        };

        let finished_at = clamp_event_time(data.get("finishedAt"), now);
        let started_at = if data.get("startedAt").is_some() {
            clamp_event_time(data.get("startedAt"), now)
        } else if let Some(dur_secs) = data
            .get("durationInSeconds")
            .and_then(Value::as_f64)
            .filter(|d| d.is_finite() && *d >= 0.0)
        {
            let dur_ms = (dur_secs * 1000.0).round() as i64;
            DateTime::<Utc>::from_timestamp_millis(finished_at.timestamp_millis() - dur_ms)
                .unwrap_or(finished_at)
        } else {
            finished_at
        };
        // A start after its end is the clocks disagreeing: the end stands.
        let started_at = started_at.min(finished_at);

        let retention_days = MonitorMetricRetention::shared()
            .retention_days(&self.pool, now)
            .await;

        let job_namespace = format!("airbyte://{workspace_id}");
        let mut pipeline = self
            .upsert_pipeline(
                project_id,
                &job_namespace,
                &connection_name,
                &[],
                &[],
                started_at,
            )
            .await?;

        let raw_job_id = read_json_text(data.get("jobId").or_else(|| data.get("job_id")), 200)
            .unwrap_or_else(|| finished_at.to_rfc3339_opts(SecondsFormat::Millis, true));
        let run_seed = format!(
            "airbyte:{}:{raw_job_id}",
            connection_id.as_deref().unwrap_or(&connection_name)
        );
        let run_id = deterministic_run_id(&run_seed);
        let success = data
            .get("success")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| {
                !data.get("status").and_then(Value::as_str).is_some_and(|s| {
                    s.eq_ignore_ascii_case("failed") || s.eq_ignore_ascii_case("error")
                })
            });
        let error_message = if success {
            None
        } else {
            let base = read_json_text(
                data.get("errorMessage")
                    .or_else(|| data.get("error_message")),
                MAX_ERROR_LENGTH,
            )
            .unwrap_or_else(|| "The Airbyte sync failed.".to_string());
            let details: Vec<String> = [
                read_json_text(data.get("errorType"), 100),
                read_json_text(data.get("errorOrigin"), 100),
            ]
            .into_iter()
            .flatten()
            .collect();
            let full = if details.is_empty() {
                base
            } else {
                format!("{base} ({})", details.join(", "))
            };
            Some(truncate_chars(&full, MAX_ERROR_LENGTH))
        };

        let mut metric_rows = Vec::new();
        self.record_pipeline_run(
            &mut pipeline,
            &PipelineRunRecordInput {
                project_id,
                run_id: &run_id,
                event_state: "START",
                event_time: started_at,
                meta: PipelineRunMeta::default(),
                inputs: &[],
                outputs: &[],
                output_asset_ids: &[],
                retention_days,
            },
            &mut metric_rows,
        )
        .await?;
        self.record_pipeline_run(
            &mut pipeline,
            &PipelineRunRecordInput {
                project_id,
                run_id: &run_id,
                event_state: if success { "COMPLETE" } else { "FAIL" },
                event_time: finished_at,
                meta: PipelineRunMeta {
                    error_message: error_message.as_deref(),
                    ..PipelineRunMeta::default()
                },
                inputs: &[],
                outputs: &[],
                output_asset_ids: &[],
                retention_days,
            },
            &mut metric_rows,
        )
        .await?;
        Ok(PipelineIngestOutcome {
            accepted: 1,
            metric_rows,
        })
    }

    async fn exchange_opamp(
        &self,
        project_id: &str,
        message: &AgentToServer,
    ) -> Result<ServerToAgent, FeedStoreError> {
        Ok(HostCollectorAgentStore::new(self.pool.clone())
            .respond(project_id, message)
            .await?)
    }

    async fn exchange_android_log_sessions(
        &self,
        project_id: &str,
        request: &DeviceLogSessions,
    ) -> Result<Value, FeedStoreError> {
        let project = Uuid::parse_str(project_id)
            .map_err(|error| FeedStoreError::Database(error.to_string()))?;
        android_log_sessions::exchange(&self.pool, &self.service, project, request, Utc::now())
            .await
    }
}
