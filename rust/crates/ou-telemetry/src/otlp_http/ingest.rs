use super::key_resources::filed_under_key;
use super::*;

struct MetricBatchSidecars {
    catalog_metrics: Vec<MetricTypeEntry>,
    metric_inventory: MetricInventoryBatch,
    swap_rate_rows: HashMap<(String, String, String), SwapRateRows>,
    engine_readings: EngineReadingsBatch,
    left_out: LeftOutData,
    monitored_resources: MonitoredResources,
}

impl OtlpIngestService {
    /// What the rows of `resource` are materialized with: its entity keys, the entity
    /// they are filed under, and its resolved retention overrides.
    pub(super) async fn row_context(
        &self,
        project_id: &str,
        resource: Option<&OtlpResource>,
        filing: &RequestFiling<'_>,
        batch: Batch,
        cfg: &ProjectPipelineConfig,
        now: DateTime<Utc>,
    ) -> Result<(RowMaterializeContext, ResolvedPrimaryEntity), IngestProcessError> {
        let res_map = resource_attr_map(resource);
        let (mut entity_keys, mut scalar_entity_keys) =
            extract_resource_entity_keys(project_id, &res_map);
        let attributes = resource.map_or(&[][..], |r| r.attributes.as_slice());
        let resolved = self
            .service_resolver
            .resolve_primary_entity(project_id, attributes, filing, batch)
            .await?;
        let resource_stamps = self
            .service_resolver
            .resolve_resource_stamps(attributes, &resolved)
            .await;
        // A database's own telemetry carries the host.name of the machine its collector runs
        // on, which is not what it describes: that host is none of its entities. Its rows
        // belong to its endpoint (until a row owns it, for the row that will) and to its row.
        let describes_database = resolved.describes_database();
        if describes_database {
            let host_key = std::mem::take(&mut scalar_entity_keys.host_entity_key);
            if !host_key.is_empty() {
                entity_keys.retain(|key| *key != host_key);
            }
        }
        if let Some(endpoint) = resolved.database_endpoint_for_entity_key() {
            let key = key_for_database_endpoint(
                project_id,
                &endpoint.host,
                endpoint.port,
                endpoint.kubernetes_cluster_name.as_deref(),
            );
            if !entity_keys.contains(&key) {
                entity_keys.push(key);
            }
        }
        if let Some(database_id) = resolved.database_id() {
            let key = key_for_database_server_row(project_id, database_id);
            if !entity_keys.contains(&key) {
                entity_keys.push(key);
            }
        }

        if let Some(environment_id) = resolved
            .infra_ids
            .get(&NonServiceResourceKind::CloudResource)
        {
            let change = self
                .service_resolver
                .keep_cloud_app(project_id, environment_id, attributes, batch.signal, now)
                .await;
            if let Some(change) = change {
                self.record_cloud_app_change(project_id, &change, now).await;
            }
        }
        self.record_changes_seen(project_id, attributes, &resolved, cfg, now)
            .await;

        // Fenced EntityRegistry reconciliation (`#14440` Finding 3): registers promoted
        // OTel entities in `"InventoryItem"` (`source = 'discovered'`) and co-occurrence
        // edges in `"InventoryItemRelationship"`, once per entity set per 5-minute window.
        if let Some(pool) = self.service_resolver.pg_pool() {
            let mut registry_entities = extract_registry_entities(
                project_id,
                &res_map,
                attributes,
                resolved.entity.entity_type,
                &resolved.entity.id,
                &resource_stamps,
            );
            // Nor is the collector's machine minted into the inventory from a database's rows.
            if describes_database {
                registry_entities.retain(|entity| entity.entity_type != EntityType::Host);
            }
            if !registry_entities.is_empty() {
                let mut sig_parts: Vec<String> = registry_entities
                    .iter()
                    .map(|e| {
                        if e.link_only {
                            format!("L:{}:{}", e.entity_type.as_str(), e.entity_key)
                        } else {
                            e.entity_key.clone()
                        }
                    })
                    .collect();
                sig_parts.sort();
                let sig = sig_parts.join(",");
                if self
                    .service_resolver
                    .claim_entity_registry_fence(project_id, &sig)
                    .await
                {
                    reconcile_entities_in_pg(pool, project_id, &registry_entities, attributes, now)
                        .await;
                }
            }
        }
        let retention_days = resolve_telemetry_retention_days(
            batch.signal,
            None,
            resolved.telemetry_retention_config.as_ref(),
            resolved.retain_telemetry_data_for_days,
            cfg.project_retention_config.as_ref(),
            (cfg.retention_days > 0).then_some(cfg.retention_days),
            cfg.max_retention_days,
        );
        Ok((
            RowMaterializeContext {
                project_id: project_id.to_string(),
                primary_entity_id: resolved.entity.id.clone(),
                primary_entity_type: resolved.entity.entity_type.to_string(),
                entity_keys,
                scalar_entity_keys,
                resource_stamps,
                retention_days,
                now,
            },
            resolved,
        ))
    }

    /// Records the deploys and rollouts a resource's telemetry tells of: the service's, when
    /// it is filed under one (`TelemetryChangeDetector.observeResource`). Never fails: a
    /// failure is logged.
    async fn record_changes_seen(
        &self,
        project_id: &str,
        attributes: &[KeyValue],
        resolved: &ResolvedPrimaryEntity,
        cfg: &ProjectPipelineConfig,
        now: DateTime<Utc>,
    ) {
        let is_service = resolved.entity.entity_type == SERVICE_ENTITY_TYPE;
        let service = is_service.then(|| {
            let name = resolved.entity_name.as_deref().unwrap_or_default();
            (resolved.entity.id.as_str(), name)
        });
        let sighting = Sighting {
            project_id,
            attributes,
            service,
            kubernetes_cluster_id: resolved
                .infra_ids
                .get(&NonServiceResourceKind::KubernetesCluster)
                .map(String::as_str),
            at: now,
        };
        let changes = self
            .service_resolver
            .change_detector
            .changes(&sighting)
            .await;
        if changes.is_empty() {
            return;
        }
        let entity = is_service.then(|| ChangeEventEntityRef {
            primary_entity_id: resolved.entity.id.clone(),
            primary_entity_type: SERVICE_ENTITY_TYPE.to_string(),
        });
        let retention_days = if is_service {
            resolve_telemetry_retention_days(
                TelemetryPillar::Metrics,
                None,
                resolved.telemetry_retention_config.as_ref(),
                resolved.retain_telemetry_data_for_days,
                cfg.project_retention_config.as_ref(),
                (cfg.retention_days > 0).then_some(cfg.retention_days),
                cfg.max_retention_days,
            )
        } else {
            DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS
        };
        for change in &changes {
            let stored = self
                .store_change_event(project_id, change, entity.as_ref(), retention_days, now)
                .await;
            if let Err(err) = stored {
                tracing::warn!("Could not record \"{}\": {err}", change.title);
            }
        }
    }

    async fn store_change_event(
        &self,
        project_id: &str,
        change: &ParsedChangeEventEntry,
        entity: Option<&ChangeEventEntityRef>,
        retention_days: i64,
        now: DateTime<Utc>,
    ) -> Result<(), IngestProcessError> {
        let row = build_change_event_db_row(change, project_id, entity, retention_days, None, now);
        let mut batches = Vec::new();
        push_ndjson_batch(&mut batches, TABLE_CHANGE_EVENT_V1, &[row])?;
        self.wal_writer
            .commit_request_batches_for_project(project_id, batches)
            .await?;
        Ok(())
    }

    /// Tells of an app's deploy or rollback: a change of the project, and a line in its
    /// environment's feed (`CloudAppChangeRecorder.record`). Never fails: a failure is logged.
    pub(super) async fn record_cloud_app_change(
        &self,
        project_id: &str,
        change: &CloudAppChange,
        now: DateTime<Utc>,
    ) {
        let stored = self
            .store_change_event(
                project_id,
                &change.entry(),
                None,
                DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS,
                now,
            )
            .await;
        if let Err(err) = stored {
            tracing::warn!(
                "Could not record that app {} went to revision {}: {err}",
                change.app_id,
                change.revision
            );
        }
        if let Some(pool) = self.service_resolver.pg_pool() {
            let written = change
                .write_feed_line(pool, project_id, self.service_resolver.dashboard_url())
                .await;
            if let Err(err) = written {
                tracing::warn!(
                    "Could not write in its environment's feed that app {} went to revision {}: {err}",
                    change.app_id,
                    change.revision
                );
            }
        }
    }

    /// The meter of the batch `authorized` sent of `signal`.
    pub(super) async fn meter(
        &self,
        authorized: &AuthorizedIngest,
        signal: BudgetSignal,
    ) -> BatchMeter<'_> {
        BatchMeter::for_batch(
            self.budget_gate.as_ref(),
            &authorized.policy.project_id,
            signal,
            &authorized.counted,
        )
        .await
    }

    /// Processes and durably commits a typed [`OtlpLogsRequest`] through the full
    /// special-log parser -> drop filter -> fail-closed scrub -> pipeline -> exception
    /// -> WAL stack (shared by `/otlp/v1/logs`, gRPC, and secondary log protocols).
    pub async fn ingest_typed_logs(
        &self,
        authorized: &AuthorizedIngest,
        req: &OtlpLogsRequest,
        service_name_header: Option<&str>,
    ) -> Result<IngestResultStats, IngestProcessError> {
        self.ingest_logs(authorized, Cow::Borrowed(req), service_name_header)
            .await
    }

    async fn ingest_logs(
        &self,
        authorized: &AuthorizedIngest,
        req: Cow<'_, OtlpLogsRequest>,
        service_name_header: Option<&str>,
    ) -> Result<IngestResultStats, IngestProcessError> {
        let req = filed_under_key(req, &authorized.policy, |req| {
            req.resource_logs
                .iter_mut()
                .map(|batch| &mut batch.resource)
                .collect()
        });
        let mut meter = self.meter(authorized, BudgetSignal::Logs).await;
        let stored = self
            .store_logs(authorized, &req, service_name_header, &mut meter)
            .await;
        meter.settle(stored.is_ok()).await;
        count_records(BudgetSignal::Logs, &stored);
        stored
    }

    pub(super) async fn store_logs(
        &self,
        authorized: &AuthorizedIngest,
        req: &OtlpLogsRequest,
        service_name_header: Option<&str>,
        meter: &mut BatchMeter<'_>,
    ) -> Result<IngestResultStats, IngestProcessError> {
        let project_id = &authorized.policy.project_id;
        let filing = RequestFiling::new(&authorized.policy, service_name_header);
        let cfg = self
            .pipeline_config
            .get_project_config(project_id, BudgetSignal::Logs)
            .await;
        let now = Utc::now();
        let mut stats = IngestResultStats::default();
        let mut pending_batches: Vec<(String, Vec<u8>, usize)> = Vec::new();

        // Fail-closed: load scrub rules BEFORE accepting any log rows.
        let scrub_rules =
            LogScrubRuleService::load_compiled(self.scrub_store.as_ref(), project_id).await?;
        let (capture_addresses, capture_users) = self
            .vault_capture_flags(
                project_id,
                SecurityVaultSignal::Log,
                &scrub_rules,
                cfg.security_events_reads_logs,
            )
            .await;
        let mut sidecars = ScrubSidecars::for_vaults(capture_addresses, capture_users);
        // The rules as they read before #11030, for the exceptions they split then.
        let earlier_rules = with_own_phone_and_ssn_patterns(&scrub_rules);
        let drop_filters = LogDropFilterService::compile(
            cfg.log_drop_filters.clone(),
            cfg.security_events_reads_logs,
        );
        let extract_exceptions = is_log_exception_extraction_enabled();
        let snapshot_dedup = k8s_snapshot_dedup_cache();
        let mut log_inventory = LogInventoryBatch::new();
        let mut openstack_events = EventBuffer::new();
        // Whether a record of the batch is an OpenStack service's, which gives the project its
        // OpenStack log defaults (`holdsOpenStackRecords`).
        let mut holds_openstack_records = false;

        let mut log_rows = Vec::new();
        let mut exc_pairs: Vec<(crate::otlp_codec::ExceptionItemV3, OccurrenceFingerprints)> =
            Vec::new();
        let mut exc_stored_only: Vec<Vec<String>> = Vec::new();
        let mut unpacked = Unpacked::rows(self.wal_writer.max_in_memory_bytes());

        for rl in &req.resource_logs {
            let batch = Batch::of(TelemetryPillar::Logs)
                .with_scopes(scope_names(rl.scope_logs.iter().map(|sl| &sl.scope)));
            let (ctx, resolved) = self
                .row_context(project_id, rl.resource.as_ref(), &filing, batch, &cfg, now)
                .await?;
            let records = rl.scope_logs.iter().map(|sl| sl.log_records.len()).sum();
            let Some(metered) = meter.admit_resource(&resolved, records) else {
                stats.dropped_rows += records;
                continue;
            };
            let openstack_cloud = resolved
                .infra_ids
                .get(&NonServiceResourceKind::OpenStackCloud)
                .cloned();

            for sl in &rl.scope_logs {
                let shared = shared_bytes(rl.resource.as_ref(), sl.scope.as_ref());
                for rec in &sl.log_records {
                    let size = log_bytes(shared, rec);
                    unpacked.with(size)?;
                    let mut row =
                        log_record_to_row(rec, rl.resource.as_ref(), sl.scope.as_ref(), &ctx);

                    holds_openstack_records |= is_openstack_log_record(&row.attributes);
                    // Special log parsers (K8s Events, OpenShift status, Proxmox notifications,
                    // OpenStack logs + mandatory secret scrubbing, MetricKit, K8s object trim)
                    // run BEFORE drop filters, scrub rules, and pipelines (Node parity).
                    let openstack_event =
                        apply_special_log_parsers(&mut row, rec.time_unix_nano > 0);

                    // The inventories read every record an agent's snapshot sends, before
                    // the unchanged-snapshot skip and the drop filters (Node's inventory
                    // hooks ran before them), so an object only seen again stays seen.
                    if let Some(body) = row.body.as_deref() {
                        let seen_at = inventory_seen_at(rec, now);
                        log_inventory.observe_log(
                            &resolved.infra_ids,
                            &row.attributes,
                            body,
                            seen_at,
                        );
                    }

                    if let Some(body) = row.body.as_deref() {
                        if snapshot_dedup.should_skip_unchanged(project_id, &row.attributes, body) {
                            stats.dropped_rows += 1;
                            continue;
                        }
                    }

                    if let Some(filter) =
                        LogDropFilterService::dropping_filter(&row, &drop_filters, rand::random)
                    {
                        stats.dropped_rows += 1;
                        count_dropped(DropFilterSignal::Logs, project_id, filter);
                        continue;
                    }
                    // What an OpenStack notification the filters kept says happened, for its
                    // cloud's feed, change events and parts (`bufferOpenStackEvent`).
                    if let (Some(cloud_id), Some(event)) =
                        (openstack_cloud.as_deref(), openstack_event)
                    {
                        let at = i64::try_from(row.time_unix_nano)
                            .map(DateTime::<Utc>::from_timestamp_nanos)
                            .unwrap_or(now);
                        openstack_events.push(cloud_id, &row.attributes, event, at);
                    }
                    let pre_scrub = row.clone();
                    LogScrubRuleService::scrub_log(
                        &mut row,
                        &scrub_rules,
                        &self.encryption_secret,
                        now,
                        &mut sidecars,
                    );
                    // Whether the rules changed it, read before the pipelines.
                    let scrub_changed = scrub_changed_record(&pre_scrub, &row);
                    LogPipelineService::process_log(&mut row, &cfg.log_pipelines);
                    let severity_bucket =
                        log_severity_retention_bucket(&row.severity_text, row.severity_number);
                    let row_retention = resolve_telemetry_retention_days(
                        TelemetryPillar::Logs,
                        Some(severity_bucket),
                        resolved.telemetry_retention_config.as_ref(),
                        resolved.retain_telemetry_data_for_days,
                        cfg.project_retention_config.as_ref(),
                        (cfg.retention_days > 0).then_some(cfg.retention_days),
                        cfg.max_retention_days,
                    );
                    if row_retention != ctx.retention_days {
                        row.retention_date = format_retention_date(now, row_retention);
                    }
                    if extract_exceptions {
                        if let Some(mut contents) =
                            read_log_exception_contents(&LogRecordReadings {
                                arrived: &pre_scrub,
                                scrub_changed,
                                stored: &row,
                                pipelines: &cfg.log_pipelines,
                                earlier_rules: earlier_rules.as_deref(),
                                encryption_secret: &self.encryption_secret,
                                now,
                            })
                        {
                            // An iOS app's crash or hang is named by its dSYMs before it is
                            // grouped (#9922).
                            if contents.is_mobile_app_fault {
                                if let Some(pool) = self.service_resolver.pg_pool() {
                                    let source: Arc<dyn AppleSymbolTableSource> =
                                        Arc::new(PgAppleSymbolTables::new(pool.clone()));
                                    contents = symbolicate_log_exception(
                                        contents,
                                        source,
                                        &row.project_id,
                                    )
                                    .await;
                                }
                            }
                            let (mut exc, mut fps, mut stored_only) = finish_log_exception(
                                contents,
                                &row,
                                &self.encryption_secret,
                                now,
                                row_retention,
                            );
                            // One iOS crash, two reports (#9923): KSCrash's and MetricKit's of
                            // the same crash on the same install. The second is kept under the
                            // first one's exception, named as a repeat of it, and counted nowhere.
                            let crashed = ExceptionContent {
                                exception_type: exc.exception_type.clone().unwrap_or_default(),
                                message: exc.message.clone().unwrap_or_default(),
                                stack_trace: exc.stack_trace.clone().unwrap_or_default(),
                            };
                            if let Some(signature) = log_crash_signature(&row, &crashed) {
                                let occurrence = RegisteredAppleCrash {
                                    occurrence_id: exc.id.clone(),
                                    fingerprint: fps.fingerprint_v1.clone(),
                                    fingerprint_v2: fps.primary_fingerprint.clone(),
                                    fingerprint_candidates: Some(fps.candidates.clone()),
                                    signature: signature.clone(),
                                    paired_with: None,
                                    recorded_at: now.timestamp_millis(),
                                };
                                if let Some(first) = pair_or_record(
                                    &row.project_id,
                                    &row.primary_entity_id,
                                    &signature,
                                    occurrence,
                                    now.timestamp_millis(),
                                )
                                .await
                                {
                                    mark_crash_repeat(&mut exc, &mut fps, &mut stored_only, &first);
                                }
                            }
                            meter.record_row(metered, None, &exc);
                            unpacked.add(size)?;
                            exc_pairs.push((exc, fps));
                            exc_stored_only.push(stored_only);
                        }
                    }
                    meter.record_row(metered, None, &row);
                    unpacked.add(size)?;
                    log_rows.push(row);
                }
            }
        }

        let exc_payloads = if let Some(pool) = self.service_resolver.pg_pool() {
            resolve_exception_items_in_pg(pool, &mut exc_pairs, &exc_stored_only).await
        } else {
            Vec::new()
        };
        let exc_rows: Vec<_> = exc_pairs.into_iter().map(|(row, _)| row).collect();

        stats.accepted_rows = log_rows.len();
        stats.exception_rows = exc_rows.len();
        push_ndjson_batch(&mut pending_batches, TABLE_LOG_V3, &log_rows)?;
        push_ndjson_batch(&mut pending_batches, TABLE_EXCEPTION_V3, &exc_rows)?;
        self.commit_batches_with_sidecars(project_id, pending_batches, &sidecars)
            .await?;
        if !exc_payloads.is_empty() {
            if let Some(pool) = self.service_resolver.pg_pool() {
                if let Err(err) =
                    save_or_update_telemetry_exceptions_batch(pool, &exc_payloads, now).await
                {
                    tracing::warn!(
                        project_id,
                        count = exc_payloads.len(),
                        error = %err,
                        "Failed to upsert TelemetryException issues from OTLP logs"
                    );
                }
            }
        }
        // Once the logs are stored, a project's first OpenStack logs give it OpenStack's default
        // drop filters and scrub rules (`OpenStackLogDefaults.ensureForProject`).
        if holds_openstack_records {
            if let Some(pool) = self.service_resolver.pg_pool() {
                openstack_log_defaults::ensure_for_project(pool, project_id).await;
            }
        }
        // Once the logs are stored: what each cloud's notifications say happened goes to its
        // feed, its change events and its parts (`OpenStackEventRecorder.record`).
        if !openstack_events.is_empty() {
            if let Some(pool) = self.service_resolver.pg_pool() {
                let recorder = EventRecorder::new(pool, &self.wal_writer);
                for (cloud_id, entry) in openstack_events.into_entries() {
                    recorder.record(project_id, &cloud_id, entry, now).await;
                }
            }
        }
        // Once the batch's log rows are stored, as Node wrote its inventories.
        if !log_inventory.is_empty() {
            if let Some(pool) = self.service_resolver.pg_pool() {
                log_inventory.flush(pool, project_id).await;
            }
        }
        Ok(stats)
    }

    /// Processes and durably commits a typed [`OtlpTracesRequest`] through the full
    /// span repair -> drop filter -> fail-closed scrub -> pipeline -> correlation -> exception
    /// -> WAL stack (shared by `/otlp/v1/traces`, gRPC, and secondary trace protocols).
    pub async fn ingest_typed_traces(
        &self,
        authorized: &AuthorizedIngest,
        req: &OtlpTracesRequest,
        service_name_header: Option<&str>,
    ) -> Result<IngestResultStats, IngestProcessError> {
        self.ingest_traces(authorized, Cow::Borrowed(req), service_name_header)
            .await
    }

    async fn ingest_traces(
        &self,
        authorized: &AuthorizedIngest,
        req: Cow<'_, OtlpTracesRequest>,
        service_name_header: Option<&str>,
    ) -> Result<IngestResultStats, IngestProcessError> {
        let req = filed_under_key(req, &authorized.policy, |req| {
            req.resource_spans
                .iter_mut()
                .map(|batch| &mut batch.resource)
                .collect()
        });
        let mut meter = self.meter(authorized, BudgetSignal::Traces).await;
        let stored = self
            .store_traces(authorized, &req, service_name_header, &mut meter)
            .await;
        meter.settle(stored.is_ok()).await;
        count_records(BudgetSignal::Traces, &stored);
        stored
    }

    pub(super) async fn store_traces(
        &self,
        authorized: &AuthorizedIngest,
        req: &OtlpTracesRequest,
        service_name_header: Option<&str>,
        meter: &mut BatchMeter<'_>,
    ) -> Result<IngestResultStats, IngestProcessError> {
        let project_id = &authorized.policy.project_id;
        let filing = RequestFiling::new(&authorized.policy, service_name_header);
        let cfg = self
            .pipeline_config
            .get_project_config(project_id, BudgetSignal::Traces)
            .await;
        let now = Utc::now();
        let mut stats = IngestResultStats::default();
        let mut pending_batches: Vec<(String, Vec<u8>, usize)> = Vec::new();

        // Fail-closed: load trace scrub rules BEFORE accepting any spans.
        let scrub_rules =
            TraceScrubRuleService::load_compiled(self.scrub_store.as_ref(), project_id).await?;
        let (capture_addresses, capture_users) = self
            .vault_capture_flags(
                project_id,
                SecurityVaultSignal::Trace,
                &scrub_rules,
                cfg.security_events_reads_traces || cfg.security_events_reads_logs,
            )
            .await;
        let mut sidecars = ScrubSidecars::for_vaults(capture_addresses, capture_users);
        let drop_filters = TraceDropFilterService::compile(cfg.trace_drop_filters.clone());

        let mut db_keys = DatabaseCallEntityKeys::new(project_id);
        let mut msg_keys = MessagingEntityKeys::new(project_id);
        let mut os_keys = OpenStackTraceEntityKeys::new(project_id);
        let mut unpacked = Unpacked::rows(self.wal_writer.max_in_memory_bytes());
        let mut span_rows = Vec::new();
        let mut exc_pairs: Vec<(crate::otlp_codec::ExceptionItemV3, OccurrenceFingerprints)> =
            Vec::new();

        for rs in &req.resource_spans {
            let (ctx, resolved) = self
                .row_context(
                    project_id,
                    rs.resource.as_ref(),
                    &filing,
                    Batch::of(TelemetryPillar::Traces),
                    &cfg,
                    now,
                )
                .await?;
            let records = rs.scope_spans.iter().map(|ss| ss.spans.len()).sum();
            let Some(metered) = meter.admit_resource(&resolved, records) else {
                stats.dropped_rows += records;
                continue;
            };

            for ss in &rs.scope_spans {
                let shared = shared_bytes(rs.resource.as_ref(), ss.scope.as_ref());
                for sp in &ss.spans {
                    let size = span_bytes(shared, sp);
                    unpacked.with(size)?;
                    let mut row = span_to_row(sp, rs.resource.as_ref(), ss.scope.as_ref(), &ctx);

                    // OpenStack OSProfiler/oslo.messaging & eBPF OBI/Beyla span repair
                    // runs BEFORE drop filters, scrub rules, and pipelines.
                    if !apply_span_repairs(&mut row) {
                        stats.dropped_rows += 1;
                        continue;
                    }

                    // Extract first-class LLM/GenAI columns BEFORE drop filters so
                    // drop filters and pipeline filters can match on `isLlmSpan`,
                    // `llmSystem`, `llmRequestModel`, `llmCost`, etc., and before scrub
                    // rules, which can hide the answer the call is judged by.
                    LlmModelPriceService::enrich_span(&mut row, &cfg.llm_price_overrides);

                    if let Some(filter) =
                        TraceDropFilterService::dropping_filter(&row, &drop_filters, rand::random)
                    {
                        stats.dropped_rows += 1;
                        count_dropped(DropFilterSignal::Traces, project_id, filter);
                        continue;
                    }
                    let pre_scrub_events = row.events.clone();
                    TraceScrubRuleService::scrub_span(
                        &mut row,
                        &scrub_rules,
                        &self.encryption_secret,
                        now,
                        &mut sidecars,
                    );
                    // Trace pipelines, then what is read off the span as it is stored:
                    // `isEntrySpan`, whether an AI call failed, `llmUserMessagePreview`.
                    TracePipelineService::process_span(
                        &mut row,
                        &cfg.trace_pipelines,
                        &cfg.llm_price_overrides,
                    );
                    db_keys.append_to_span(&mut row);
                    msg_keys.append_to_span(&mut row);
                    os_keys.append_to_span(&mut row);

                    let status_bucket = span_status_retention_bucket(row.status_code.unwrap_or(0));
                    let row_retention = resolve_telemetry_retention_days(
                        TelemetryPillar::Traces,
                        Some(status_bucket),
                        resolved.telemetry_retention_config.as_ref(),
                        resolved.retain_telemetry_data_for_days,
                        cfg.project_retention_config.as_ref(),
                        (cfg.retention_days > 0).then_some(cfg.retention_days),
                        cfg.max_retention_days,
                    );
                    if row_retention != ctx.retention_days {
                        row.retention_date = format_retention_date(now, row_retention);
                    }

                    let extracted = extract_exceptions_with_fingerprints_from_span(
                        &row,
                        Some(&pre_scrub_events),
                        &self.encryption_secret,
                        now,
                        row_retention,
                    );
                    for (exc, _) in &extracted {
                        meter.record_row(metered, None, exc);
                    }
                    exc_pairs.extend(extracted);
                    meter.record_row(metered, None, &row);
                    unpacked.add(size)?;
                    span_rows.push(row);
                }
            }
        }

        let exc_payloads = if let Some(pool) = self.service_resolver.pg_pool() {
            resolve_exception_items_in_pg(pool, &mut exc_pairs, &[]).await
        } else {
            Vec::new()
        };
        let exc_rows: Vec<_> = exc_pairs.into_iter().map(|(row, _)| row).collect();

        stats.accepted_rows = span_rows.len();
        stats.exception_rows = exc_rows.len();
        push_ndjson_batch(&mut pending_batches, TABLE_SPAN_V3, &span_rows)?;
        push_ndjson_batch(&mut pending_batches, TABLE_EXCEPTION_V3, &exc_rows)?;
        self.commit_batches_with_sidecars(project_id, pending_batches, &sidecars)
            .await?;
        if !exc_payloads.is_empty() {
            if let Some(pool) = self.service_resolver.pg_pool() {
                if let Err(err) =
                    save_or_update_telemetry_exceptions_batch(pool, &exc_payloads, now).await
                {
                    tracing::warn!(
                        project_id,
                        count = exc_payloads.len(),
                        error = %err,
                        "Failed to upsert TelemetryException issues from OTLP traces"
                    );
                }
            }
        }
        Ok(stats)
    }

    /// Processes and durably commits a typed [`OtlpMetricsRequest`] through reserved-name
    /// filtering, metric pipeline rules, entity correlation, catalog indexing, and WAL
    /// (shared by `/otlp/v1/metrics`, gRPC, and secondary metric protocols).
    pub async fn ingest_typed_metrics(
        &self,
        authorized: &AuthorizedIngest,
        req: &OtlpMetricsRequest,
        service_name_header: Option<&str>,
    ) -> Result<IngestResultStats, IngestProcessError> {
        self.ingest_metrics(authorized, Cow::Borrowed(req), service_name_header)
            .await
    }

    async fn ingest_metrics(
        &self,
        authorized: &AuthorizedIngest,
        req: Cow<'_, OtlpMetricsRequest>,
        service_name_header: Option<&str>,
    ) -> Result<IngestResultStats, IngestProcessError> {
        let req = filed_under_key(req, &authorized.policy, |req| {
            req.resource_metrics
                .iter_mut()
                .map(|batch| &mut batch.resource)
                .collect()
        });
        let mut meter = self.meter(authorized, BudgetSignal::Metrics).await;
        let stored = self
            .store_metrics(authorized, &req, service_name_header, &mut meter)
            .await;
        meter.settle(stored.is_ok()).await;
        count_records(BudgetSignal::Metrics, &stored);
        stored
    }

    async fn prepare_resource_metrics<'a>(
        &self,
        project_id: &str,
        resolved: &ResolvedPrimaryEntity,
        is_proxmox_push: bool,
        rm: &mut Cow<'a, ResourceMetrics>,
        ctx: &mut RowMaterializeContext,
        metric_inventory: &mut MetricInventoryBatch,
    ) -> (
        Option<Arc<inventory::openstack::large_clouds::CloudChoice>>,
        Option<String>,
    ) {
        // What a large OpenStack cloud chose to keep: most of its series are not.
        let mut large_cloud = None;
        if let Some(pool) = self.service_resolver.pg_pool() {
            if let Some(cluster_id) = resolved
                .infra_ids
                .get(&NonServiceResourceKind::ProxmoxCluster)
                .filter(|_| is_proxmox_push)
            {
                inventory::proxmox_native::append_silent_node_reports(
                    pool,
                    project_id,
                    cluster_id,
                    rm.to_mut(),
                    &mut metric_inventory.proxmox.silent_nodes,
                )
                .await;
            }
            if let Some(pool_id) = resolved.infra_ids.get(&NonServiceResourceKind::XcpNgPool) {
                if let Some(identifier) =
                    inventory::xcp_ng::pool_identifier(inventory::attributes_of(rm))
                {
                    inventory::xcp_ng::normalize_series(
                        pool,
                        project_id,
                        pool_id,
                        &identifier,
                        rm.to_mut(),
                    )
                    .await;
                }
            }
            if let Some(cloud_id) = resolved
                .infra_ids
                .get(&NonServiceResourceKind::OpenStackCloud)
            {
                inventory::openstack::instances::normalize(pool, project_id, cloud_id, rm).await;
                let choice = inventory::openstack::large_clouds::read_choice(pool, cloud_id).await;
                large_cloud = Some(choice).filter(|choice| choice.is_summary_mode());
            }
        }
        // A generic ephemeral volume's usage names its claim before its rows are
        // built, as the receiver names any other claim's volume (Node's
        // `KubernetesEphemeralVolumeClaims.nameClaim`).
        let volume_claim = match inventory::kubernetes::cluster_id(&resolved.infra_ids) {
            Some(cluster_id) => {
                inventory::kubernetes::volume_claims::name_volume_claim(
                    self.service_resolver.pg_pool(),
                    project_id,
                    cluster_id,
                    rm.resource
                        .as_ref()
                        .map_or(&[][..], |resource| resource.attributes.as_slice()),
                )
                .await
            }
            None => None,
        };
        if let Some(claim) = &volume_claim {
            ctx.resource_stamps.insert(
                format!(
                    "resource.{}",
                    inventory::kubernetes::volume_claims::K8S_CLAIM_NAME_ATTRIBUTE
                ),
                claim.clone(),
            );
            ctx.resource_stamps.insert(
                format!(
                    "resource.{}",
                    inventory::kubernetes::volume_claims::K8S_VOLUME_TYPE_ATTRIBUTE
                ),
                inventory::kubernetes::volume_claims::K8S_CLAIM_VOLUME_TYPE.to_string(),
            );
        }
        (large_cloud, volume_claim)
    }

    async fn flush_metric_sidecars(
        &self,
        authorized: &AuthorizedIngest,
        req: &OtlpMetricsRequest,
        now: DateTime<Utc>,
        sidecars: MetricBatchSidecars,
    ) {
        let project_id = &authorized.policy.project_id;
        if !sidecars.catalog_metrics.is_empty() {
            self.service_resolver
                .index_metrics(project_id, &sidecars.catalog_metrics)
                .await;
        }
        if let Some(pool) = self.service_resolver.pg_pool() {
            run_batch_host_enrichment(
                pool,
                &self.service_resolver,
                project_id,
                &req.resource_metrics,
                now,
            )
            .await;
            if !sidecars.metric_inventory.is_empty() {
                let worked_out = sidecars.metric_inventory.flush(pool, project_id).await;
                self.store_swap_rates(project_id, &worked_out.swap_rates, &sidecars.swap_rate_rows)
                    .await;
                if !worked_out.openstack_summaries.is_empty() {
                    self.store_openstack_summaries(authorized, worked_out.openstack_summaries)
                        .await;
                }
            }
            if !sidecars.engine_readings.is_empty() {
                sidecars
                    .engine_readings
                    .flush(pool, &SnapshotThrottle::global())
                    .await;
            }
        }
        self.service_resolver
            .note_left_out(project_id, sidecars.left_out)
            .await;
        if !sidecars.monitored_resources.is_empty() {
            self.service_resolver
                .keep_monitored_resources(project_id, sidecars.monitored_resources)
                .await;
        }
    }

    pub(super) async fn store_metrics(
        &self,
        authorized: &AuthorizedIngest,
        req: &OtlpMetricsRequest,
        service_name_header: Option<&str>,
        meter: &mut BatchMeter<'_>,
    ) -> Result<IngestResultStats, IngestProcessError> {
        let project_id = &authorized.policy.project_id;
        let filing = RequestFiling::new(&authorized.policy, service_name_header);
        let cfg = self
            .pipeline_config
            .get_project_config(project_id, BudgetSignal::Metrics)
            .await;
        let now = Utc::now();
        let mut stats = IngestResultStats::default();
        let sidecars = ScrubSidecars::default();
        let mut pending_batches: Vec<(String, Vec<u8>, usize)> = Vec::new();

        let mut db_keys = DatabaseCallEntityKeys::new(project_id);
        let mut msg_keys = MessagingEntityKeys::new(project_id);
        let mut monitored_resources = MonitoredResources::default();
        let mut unpacked = Unpacked::rows(self.wal_writer.max_in_memory_bytes());
        let mut metric_rows = Vec::new();
        let mut catalog_map: HashMap<String, MetricTypeEntry> = HashMap::new();
        let mut metric_inventory = MetricInventoryBatch::new();

        // The vCenter objects whose swap rates are stored as metrics, with what their rows
        // are made with.
        let mut swap_rate_rows: HashMap<(String, String, String), SwapRateRows> = HashMap::new();
        let mut heartbeats = HostHeartbeats::of(&req.resource_metrics);
        let mut left_out = LeftOutData::default();
        let mut engine_readings = EngineReadingsBatch::default();

        for sent in &req.resource_metrics {
            if self
                .service_resolver
                .leaves_out(project_id, sent, &mut left_out)
                .await
            {
                continue;
            }
            let mut rm = Cow::Borrowed(sent);
            inventory::received_names::file_under_read_names(&mut rm);
            // Proxmox VE's own push is given the agent's series, and its cluster's name,
            // before anything reads it.
            let is_proxmox_push =
                inventory::proxmox_native::is_native_push(inventory::attributes_of(&rm));
            if is_proxmox_push {
                inventory::proxmox_native::normalize(rm.to_mut());
            }
            let has_host_metrics =
                scan_host_infra_stats_from_metrics(&rm.scope_metrics).has_infra_signal;
            let batch = Batch {
                has_host_metrics,
                ..Batch::of(TelemetryPillar::Metrics)
            }
            .with_scopes(scope_names(rm.scope_metrics.iter().map(|sm| &sm.scope)));
            let (mut ctx, resolved) = self
                .row_context(project_id, rm.resource.as_ref(), &filing, batch, &cfg, now)
                .await?;
            let records = rm
                .scope_metrics
                .iter()
                .flat_map(|sm| &sm.metrics)
                .map(|metric| metric_point_count(&metric.data).max(1))
                .sum();
            let Some(metered) = meter.admit_resource(&resolved, records) else {
                stats.dropped_rows += records;
                continue;
            };
            let (large_cloud, volume_claim) = self
                .prepare_resource_metrics(
                    project_id,
                    &resolved,
                    is_proxmox_push,
                    &mut rm,
                    &mut ctx,
                    &mut metric_inventory,
                )
                .await;
            let rm: &ResourceMetrics = &rm;
            metric_inventory.observe_resource_metrics(
                &resolved.infra_ids,
                rm,
                volume_claim.as_deref(),
                now,
            );
            // What a database's engine reports, as its alert templates read it.
            if let Some(database_id) = resolved.database_id() {
                engine_readings.observe(
                    database_id,
                    inventory::attributes_of(rm),
                    &rm.scope_metrics,
                );
            }
            if let Some(vcenter_id) = resolved
                .infra_ids
                .get(&NonServiceResourceKind::VMwareVCenter)
            {
                if let Some(object) =
                    inventory::vmware::resolve_identity(inventory::attributes_of(rm))
                        .filter(inventory::vmware::has_swap_rate_metrics)
                {
                    swap_rate_rows
                        .entry((
                            vcenter_id.clone(),
                            object.kind.to_string(),
                            object.external_id,
                        ))
                        .or_insert_with(|| SwapRateRows {
                            resource: rm.resource.clone(),
                            ctx: ctx.clone(),
                        });
                }
            }
            let iot_fleet_id = resolved.infra_ids.get(&NonServiceResourceKind::IoTFleet);

            let catalog_service_id = (ctx.primary_entity_type == SERVICE_ENTITY_TYPE
                && !ctx.primary_entity_id.is_empty())
            .then(|| ctx.primary_entity_id.clone());

            // A database's collector is no host's, unless it reads the machine too.
            let is_a_database_s = !has_host_metrics
                && resolved
                    .infra_ids
                    .contains_key(&NonServiceResourceKind::DatabaseServer);
            let heartbeat = (!is_a_database_s)
                .then(|| heartbeats.beat(inventory::attributes_of(rm), now))
                .flatten();
            if let Some(heartbeat) = heartbeat {
                metric_rows.extend(metric_to_rows(&heartbeat, rm.resource.as_ref(), None, &ctx));
                catalogue(
                    &mut catalog_map,
                    MetricTypeEntry {
                        name: heartbeat.name,
                        description: Some(heartbeat.description),
                        unit: Some(heartbeat.unit),
                        is_monotonic: None,
                        aggregation_temporality: None,
                        service_ids: catalog_service_id.iter().cloned().collect(),
                    },
                );
            }
            // What a browser or a phone sends names no resource of a cloud's monitoring.
            let may_name_cloud_resources =
                resolved.entity.entity_type != RUM_APPLICATION_ENTITY_TYPE;

            for sm in &rm.scope_metrics {
                let shared = shared_bytes(rm.resource.as_ref(), sm.scope.as_ref());
                for m in &sm.metrics {
                    // Reject sender-forged metrics using reserved OneUptime prefixes
                    // (usage, ingestion budget, Kubernetes cost, session replay, VMware, etc.).
                    if is_reserved_metric_name(&m.name) {
                        stats.dropped_rows += metric_point_count(&m.data).max(1);
                        continue;
                    }

                    let (is_monotonic, temporality_code) = match &m.data {
                        OtlpMetricData::Sum {
                            is_monotonic,
                            aggregation_temporality,
                            ..
                        } => (Some(*is_monotonic), Some(*aggregation_temporality)),
                        OtlpMetricData::Histogram {
                            aggregation_temporality,
                            ..
                        }
                        | OtlpMetricData::ExponentialHistogram {
                            aggregation_temporality,
                            ..
                        } => (None, Some(*aggregation_temporality)),
                        OtlpMetricData::Gauge(_)
                        | OtlpMetricData::Summary(_)
                        | OtlpMetricData::Empty => (None, None),
                    };
                    let aggregation_temporality = match temporality_code {
                        Some(1) => Some("Delta".to_string()),
                        Some(2) => Some("Cumulative".to_string()),
                        _ => None,
                    };

                    // Node stored a metric under its name in lower case, whatever case it
                    // was sent in.
                    let metric_name = m.name.to_lowercase();
                    // The unit its values are in, where its scraper says another or none.
                    let scope_name = sm.scope.as_ref().map(|scope| scope.name.as_str());
                    let unit = inventory::storage_array::stored_unit(
                        &metric_name,
                        stored_unit(scope_name, &metric_name, Some(m.unit.as_str())),
                    );
                    let number_points = m.data.number_points();
                    let iot_fleet_id =
                        iot_fleet_id.filter(|_| inventory::iot::is_snapshot_metric(&metric_name));
                    let size = metric_bytes(shared, m);
                    unpacked.with(size)?;
                    let rows = metric_to_rows(m, rm.resource.as_ref(), sm.scope.as_ref(), &ctx);
                    let row_size = size / rows.len().max(1);
                    for (index, mut raw_row) in rows.into_iter().enumerate() {
                        // One row is made of each point, in their order.
                        let point = number_points.get(index);
                        let is_left_out =
                            large_cloud
                                .as_ref()
                                .zip(point)
                                .is_some_and(|(cloud, point)| {
                                    !cloud.keeps(&metric_name, &point.attributes)
                                });
                        if is_left_out {
                            continue;
                        }
                        if raw_row.name != metric_name {
                            raw_row.name.clone_from(&metric_name);
                        }
                        let Some(mut row) = MetricPipelineRuleService::apply_rules(
                            raw_row,
                            &cfg.metric_rules,
                            rand::random,
                        ) else {
                            stats.dropped_rows += 1;
                            continue;
                        };
                        if let Some((fleet_id, point)) = iot_fleet_id.zip(point) {
                            metric_inventory.observe_iot_point(fleet_id, &metric_name, point, now);
                        }
                        db_keys.append_to_metric(&mut row);
                        msg_keys.append_to_metric(&mut row);
                        if may_name_cloud_resources {
                            monitored_resources.observe(&row);
                        }

                        if !row.name.is_empty() {
                            let said =
                                |text: &str| Some(text.to_string()).filter(|text| !text.is_empty());
                            catalogue(
                                &mut catalog_map,
                                MetricTypeEntry {
                                    name: row.name.clone(),
                                    description: said(&m.description),
                                    unit: unit.and_then(said),
                                    is_monotonic,
                                    aggregation_temporality: aggregation_temporality.clone(),
                                    service_ids: catalog_service_id.iter().cloned().collect(),
                                },
                            );
                        }

                        meter.record_row(metered, Some(&row.name), &row);
                        unpacked.add(row_size)?;
                        metric_rows.push(row);
                    }
                }
            }
        }

        let catalog_metrics: Vec<MetricTypeEntry> = catalog_map.into_values().collect();
        stats.accepted_rows = metric_rows.len();
        push_ndjson_batch(&mut pending_batches, TABLE_METRIC_V3, &metric_rows)?;
        self.commit_batches_with_sidecars(project_id, pending_batches, &sidecars)
            .await?;

        self.flush_metric_sidecars(
            authorized,
            req,
            now,
            MetricBatchSidecars {
                catalog_metrics,
                metric_inventory,
                swap_rate_rows,
                engine_readings,
                left_out,
                monitored_resources,
            },
        )
        .await;
        Ok(stats)
    }

    /// `writeOpenStackSummarySeries`: how many instances the large clouds hold, stored as if
    /// each cloud's collector had sent it. Never fails: a failure is logged, and the next
    /// count is stored.
    pub(super) fn store_openstack_summaries<'a>(
        &'a self,
        authorized: &'a AuthorizedIngest,
        resource_metrics: Vec<ResourceMetrics>,
    ) -> futures::future::BoxFuture<'a, ()> {
        // Of the project, and not of the key that happened to bring the batch: a key may be
        // held to one service. The counts are the server's own, so no budget counted them.
        let of_the_project = AuthorizedIngest {
            policy: TelemetryIngestionKeyPolicy {
                key_type: TelemetryIngestionKeyType::Server,
                pinned_service_name: None,
                ..authorized.policy.clone()
            },
            resolved_client_origin: None,
            counted: BatchCount::default(),
        };
        Box::pin(async move {
            let request = OtlpMetricsRequest { resource_metrics };
            if let Err(err) = self
                .ingest_typed_metrics(&of_the_project, &request, None)
                .await
            {
                tracing::warn!("The counts of a large OpenStack cloud were not written: {err}");
            }
        })
    }

    /// `writeVMwareSwapRateMetrics`: the swap rates worked out between two reports of a
    /// vCenter, stored beside the vCenter's own metrics. Never fails: a failure is logged,
    /// and the next report's rates are stored.
    pub(super) async fn store_swap_rates(
        &self,
        project_id: &str,
        swap_rates: &[inventory::vmware::SwapRate],
        rows_of: &HashMap<(String, String, String), SwapRateRows>,
    ) {
        let mut rows = Vec::new();
        let mut catalog: Vec<MetricTypeEntry> = Vec::new();
        for rate in swap_rates {
            let Some(made_with) = rows_of.get(&(
                rate.vcenter_id.clone(),
                rate.kind.clone(),
                rate.external_id.clone(),
            )) else {
                continue;
            };
            for metric in rate.metrics() {
                rows.extend(metric_to_rows(
                    &metric,
                    made_with.resource.as_ref(),
                    None,
                    &made_with.ctx,
                ));
                if !catalog.iter().any(|entry| entry.name == metric.name) {
                    catalog.push(MetricTypeEntry {
                        name: metric.name,
                        description: Some(metric.description),
                        unit: Some(metric.unit),
                        is_monotonic: None,
                        aggregation_temporality: None,
                        service_ids: Vec::new(),
                    });
                }
            }
        }
        if rows.is_empty() {
            return;
        }
        let mut batches = Vec::new();
        let stored = match push_ndjson_batch(&mut batches, TABLE_METRIC_V3, &rows) {
            Ok(()) => {
                self.commit_batches_with_sidecars(project_id, batches, &ScrubSidecars::default())
                    .await
            }
            Err(err) => Err(IngestProcessError::from(err)),
        };
        match stored {
            Ok(()) => {
                self.service_resolver
                    .index_metrics(project_id, &catalog)
                    .await
            }
            Err(err) => tracing::warn!("VMware swap rate metrics were not written: {err}"),
        }
    }

    /// Processes and durably commits a typed [`OtlpProfilesRequest`] through service
    /// resolution, retention resolution, and WAL (shared by `/otlp/v1/profiles`, gRPC,
    /// and Pyroscope profile ingestion).
    pub async fn ingest_typed_profiles(
        &self,
        authorized: &AuthorizedIngest,
        req: &OtlpProfilesRequest,
        service_name_header: Option<&str>,
    ) -> Result<IngestResultStats, IngestProcessError> {
        self.ingest_profiles(authorized, Cow::Borrowed(req), service_name_header)
            .await
    }

    async fn ingest_profiles(
        &self,
        authorized: &AuthorizedIngest,
        req: Cow<'_, OtlpProfilesRequest>,
        service_name_header: Option<&str>,
    ) -> Result<IngestResultStats, IngestProcessError> {
        let req = filed_under_key(req, &authorized.policy, |req| {
            req.resource_profiles
                .iter_mut()
                .map(|batch| &mut batch.resource)
                .collect()
        });
        let mut meter = self.meter(authorized, BudgetSignal::Profiles).await;
        let stored = self
            .store_profiles(authorized, &req, service_name_header, &mut meter)
            .await;
        meter.settle(stored.is_ok()).await;
        count_records(BudgetSignal::Profiles, &stored);
        stored
    }

    pub(super) async fn store_profiles(
        &self,
        authorized: &AuthorizedIngest,
        req: &OtlpProfilesRequest,
        service_name_header: Option<&str>,
        meter: &mut BatchMeter<'_>,
    ) -> Result<IngestResultStats, IngestProcessError> {
        let project_id = &authorized.policy.project_id;
        let filing = RequestFiling::new(&authorized.policy, service_name_header);
        let cfg = self
            .pipeline_config
            .get_project_config(project_id, BudgetSignal::Profiles)
            .await;
        let now = Utc::now();
        let mut stats = IngestResultStats::default();
        let sidecars = ScrubSidecars::default();
        let mut pending_batches: Vec<(String, Vec<u8>, usize)> = Vec::new();

        let tables = ProfileTables::of(&req.dictionary);
        let mut unpacked = Unpacked::rows(self.wal_writer.max_in_memory_bytes());
        let mut profile_rows = Vec::new();
        let mut sample_rows = Vec::new();
        let mut stack_rows = Vec::new();

        for rp in &req.resource_profiles {
            let (ctx, resolved) = self
                .row_context(
                    project_id,
                    rp.resource.as_ref(),
                    &filing,
                    Batch::of(TelemetryPillar::Profiles),
                    &cfg,
                    now,
                )
                .await?;
            let records = rp.scope_profiles.iter().map(|sp| sp.profiles.len()).sum();
            let Some(metered) = meter.admit_resource(&resolved, records) else {
                stats.dropped_rows += records;
                continue;
            };

            for sp in &rp.scope_profiles {
                let shared = shared_bytes(rp.resource.as_ref(), sp.scope.as_ref());
                for prof in &sp.profiles {
                    unpacked.add(tables.profile_bytes(shared, prof))?;
                    let (p_row, s_rows, st_rows) = profile_to_rows(
                        prof,
                        &req.dictionary,
                        rp.resource.as_ref(),
                        sp.scope.as_ref(),
                        &ctx,
                    );
                    meter.record_row(metered, None, &p_row);
                    for sample in &s_rows {
                        meter.record_row(metered, None, sample);
                    }
                    profile_rows.push(p_row);
                    sample_rows.extend(s_rows);
                    stack_rows.extend(st_rows);
                }
            }
        }

        stats.accepted_rows = profile_rows.len();
        push_ndjson_batch(&mut pending_batches, TABLE_PROFILE_V3, &profile_rows)?;
        push_ndjson_batch(&mut pending_batches, TABLE_PROFILE_SAMPLE_V3, &sample_rows)?;
        push_ndjson_batch(&mut pending_batches, TABLE_PROFILE_STACK_V1, &stack_rows)?;
        self.commit_batches_with_sidecars(project_id, pending_batches, &sidecars)
            .await?;
        Ok(stats)
    }

    pub(crate) async fn vault_capture_flags(
        &self,
        project_id: &str,
        signal: SecurityVaultSignal,
        scrub_rules: &[crate::pipelines::CompiledScrubRule],
        config_reads_signal: bool,
    ) -> (bool, bool) {
        let want_addresses = hashes_ip_addresses(scrub_rules);
        let want_users = hashes_users(scrub_rules);
        if !want_addresses && !want_users {
            return (false, false);
        }
        let reads = if let Some(pool) = self.service_resolver.pg_pool() {
            reads_project_telemetry(pool, project_id, signal).await
        } else {
            config_reads_signal
        };
        if reads {
            (want_addresses, want_users)
        } else {
            (false, false)
        }
    }

    pub(super) async fn commit_batches_with_sidecars(
        &self,
        project_id: &str,
        mut pending_batches: Vec<(String, Vec<u8>, usize)>,
        sidecars: &ScrubSidecars,
    ) -> Result<(), IngestProcessError> {
        push_ndjson_batch(
            &mut pending_batches,
            TABLE_SCRUB_RULE_VALUE_COUNT_V1,
            &sidecars.value_counts,
        )?;

        self.wal_writer
            .commit_request_batches_for_project(project_id, pending_batches)
            .await?;

        // Fail toward privacy: write Security Events address & user vaults AFTER signal rows are
        // committed, never failing or delaying the batch if vault storage is unavailable.
        if !sidecars.address_vault.is_empty() || !sidecars.user_vault.is_empty() {
            flush_security_vaults(
                self.wal_writer.as_ref(),
                self.service_resolver.pg_pool(),
                project_id,
                &sidecars.address_vault,
                &sidecars.user_vault,
            )
            .await;
        }
        Ok(())
    }

    /// Decodes, processes (special parsers/repairs -> drop -> fail-closed scrub -> pipelines
    /// and LLM pricing -> correlation -> exceptions), and stages rows and sidecars into
    /// `WalBatchWriter` for one OTLP signal payload.
    pub async fn ingest_decoded_signal(
        &self,
        authorized: &AuthorizedIngest,
        signal: BudgetSignal,
        is_protobuf: bool,
        decompressed: &[u8],
        service_name_header: Option<&str>,
    ) -> Result<IngestResultStats, IngestProcessError> {
        match signal {
            BudgetSignal::Logs => {
                let req = if is_protobuf {
                    decode_logs_protobuf(decompressed)?
                } else {
                    decode_logs_json(decompressed)?
                };
                count_decoded(BudgetSignal::Logs, decompressed.len());
                self.ingest_logs(authorized, Cow::Owned(req), service_name_header)
                    .await
            }
            BudgetSignal::Traces => {
                let req = if is_protobuf {
                    decode_traces_protobuf(decompressed)?
                } else {
                    decode_traces_json(decompressed)?
                };
                count_decoded(BudgetSignal::Traces, decompressed.len());
                self.ingest_traces(authorized, Cow::Owned(req), service_name_header)
                    .await
            }
            BudgetSignal::Metrics => {
                let req = if is_protobuf {
                    decode_metrics_protobuf(decompressed)?
                } else {
                    decode_metrics_json(decompressed)?
                };
                count_decoded(BudgetSignal::Metrics, decompressed.len());
                self.ingest_metrics(authorized, Cow::Owned(req), service_name_header)
                    .await
            }
            BudgetSignal::Profiles => {
                let req = if is_protobuf {
                    decode_profiles_protobuf(decompressed)?
                } else {
                    decode_profiles_json(decompressed)?
                };
                count_decoded(BudgetSignal::Profiles, decompressed.len());
                self.ingest_profiles(authorized, Cow::Owned(req), service_name_header)
                    .await
            }
            BudgetSignal::SecurityEvents => Ok(IngestResultStats::default()),
        }
    }
}
