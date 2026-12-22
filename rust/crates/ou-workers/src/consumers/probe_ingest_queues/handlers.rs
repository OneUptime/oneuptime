//! Connection test, XCP-ng, OpenStack, data security, and data observability handlers.

use super::helpers::*;
use super::*;
use crate::cron::HandlerError;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_model_hooks::xcp_ng_events::{
    assign_pools_to_connection_pg, find_pool_identifiers_read_by_connection_pg,
    ingest_probe_events, normalize_pool_identifier, prepare_probe_metrics, prepare_stale_markers,
    read_reported_pool_ids, read_reported_pools, PgXcpNgPoolEventsStore, PgXcpNgProbeEventsPools,
    XcpNgEventSource, XcpNgEventsReport, XcpNgPoolMessage, XcpNgPoolState,
    XcpNgProbeEventsIngestInput,
};
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

struct XcpNgCollectionContext<'a> {
    project_id: Uuid,
    connection_id: Uuid,
    probe_id: Uuid,
    connection_name: &'a str,
    collection: &'a Value,
    is_xapi: bool,
    is_success: bool,
    is_current: bool,
    collected_at: DateTime<Utc>,
}

impl ProbeIngestQueueConsumer {
    pub(super) async fn handle_connection_test(
        &self,
        probe_id: Uuid,
        body: &Value,
        target: ConnectionTestTarget,
    ) -> Result<(), HandlerError> {
        let result = body.get("result").unwrap_or(body);
        let Some(test_id) = parse_uuid_field(result, target.id_field).or_else(|| {
            target
                .id_field_alias
                .and_then(|alias| parse_uuid_field(result, alias))
        }) else {
            return Ok(());
        };
        let succeeded = result
            .get("succeeded")
            .and_then(Value::as_bool)
            .or_else(|| {
                result
                    .get("status")
                    .and_then(Value::as_str)
                    .map(|s| s == "Succeeded")
            })
            .unwrap_or(false);
        let status = if succeeded { "Succeeded" } else { "Failed" };
        let error_code = if succeeded {
            None
        } else {
            result
                .get("errorCode")
                .and_then(Value::as_str)
                .map(|s| clip_chars(s, 100))
        };
        let error_message = if succeeded {
            None
        } else {
            result
                .get("errorMessage")
                .and_then(Value::as_str)
                .map(|s| clip_chars(s, MAX_STATUS_MESSAGE_CHARS))
        };
        let summary: Option<Value> =
            result
                .get("summary")
                .filter(|v| !v.is_null())
                .map(|v| match v {
                    Value::String(s) => {
                        json!({ "message": clip_chars(s, MAX_STATUS_MESSAGE_CHARS) })
                    }
                    other => other.clone(),
                });
        let identity_value = target
            .identity_field
            .and_then(|field| result.get(field))
            .filter(|v| !v.is_null());

        let mut set_clauses = vec![
            r#""status" = $3"#.to_string(),
            r#""errorCode" = $4"#.to_string(),
            r#""errorMessage" = $5"#.to_string(),
            r#""summary" = COALESCE($6, "summary")"#.to_string(),
            r#""completedAt" = NOW()"#.to_string(),
            r#""updatedAt" = NOW()"#.to_string(),
            r#""version" = "version" + 1"#.to_string(),
        ];
        if let Some(id_col) = target.identity_col {
            set_clauses.push(format!(r#""{id_col}" = COALESCE($7, "{id_col}")"#));
        }
        // Always wipe write-only credentials stored on the connection test row once finished.
        for secret_col in target.secret_cols {
            set_clauses.push(format!(r#""{secret_col}" = NULL"#));
        }
        let sql = format!(
            r#"UPDATE "{table}"
               SET {sets}
               WHERE "_id" = $1
                 AND "probeId" = $2
                 AND "status" IN ('Pending', 'Running')
                 AND "deletedAt" IS NULL"#,
            table = target.table,
            sets = set_clauses.join(", "),
        );
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(test_id)
            .bind(probe_id)
            .bind(status)
            .bind(error_code)
            .bind(error_message)
            .bind(summary);
        if target.identity_col.is_some() {
            query = query.bind(identity_value);
        }
        query.execute(&self.deps.pool).await.map_err(db_err)?;
        Ok(())
    }

    async fn persist_xcp_ng_collection_status(
        &self,
        ctx: &XcpNgCollectionContext<'_>,
        status: &str,
        counts_as_successful: bool,
        is_api_token_set: bool,
    ) -> Result<(), HandlerError> {
        let XcpNgCollectionContext {
            connection_id,
            probe_id,
            collection,
            is_xapi,
            is_success,
            is_current,
            collected_at,
            ..
        } = *ctx;
        let error_code = if is_success {
            None
        } else {
            collection
                .get("errorCode")
                .and_then(Value::as_str)
                .map(|s| clip_chars(s, 100))
        };
        let error_message = if is_success {
            None
        } else {
            collection
                .get("errorMessage")
                .and_then(Value::as_str)
                .map(|s| clip_chars(s, MAX_STATUS_MESSAGE_CHARS))
        };
        let is_cert_trust_error = matches!(
            error_code.as_deref(),
            Some("UntrustedCertificate" | "CertificateChanged" | "CertificateUntrusted")
        );
        let presented_cert: Option<Value> = if !is_success && is_cert_trust_error {
            collection
                .get("presentedCertificate")
                .filter(|v| v.is_object())
                .cloned()
        } else {
            None
        };
        let summary: Option<Value> =
            collection
                .get("summary")
                .filter(|v| !v.is_null())
                .map(|v| match v {
                    Value::String(s) => {
                        json!({ "message": clip_chars(s, MAX_STATUS_MESSAGE_CHARS) })
                    }
                    other => other.clone(),
                });

        let xapi_account_kind = if is_success && is_xapi {
            summary
                .as_ref()
                .and_then(|s| s.get("account"))
                .and_then(|a| a.get("kind"))
                .and_then(Value::as_str)
                .map(|s| clip_chars(s, 100))
        } else {
            None
        };
        let xapi_pool_id = if is_success && is_xapi {
            collection
                .get("xapiPoolId")
                .and_then(Value::as_str)
                .map(normalize_pool_identifier)
                .filter(|s| !s.is_empty())
                .map(|s| clip_chars(&s, 100))
        } else {
            None
        };
        let xapi_master_address = if is_success && is_xapi {
            collection
                .get("xapiMasterAddress")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| s.len() >= 8 && s[..8].eq_ignore_ascii_case("https://"))
                .map(|s| clip_chars(s, MAX_STATUS_MESSAGE_CHARS))
        } else {
            None
        };
        let xapi_pool_hosts = if is_success && is_xapi {
            sanitize_xcp_ng_pool_hosts(collection.get("xapiPoolHosts"))
        } else {
            None
        };
        let xapi_watermark = if is_success && is_xapi {
            sanitize_xcp_ng_watermark(collection.get("messageWatermark"))
        } else {
            None
        };

        if is_current {
            sqlx::query(
                r#"UPDATE "XcpNgConnection"
                   SET "collectionStatus" = $3,
                       "collectionErrorCode" = $4,
                       "collectionError" = $5,
                       "presentedCertificate" = $6,
                       "collectionSummary" = COALESCE($7, "collectionSummary"),
                       "lastCollectionAt" = $8,
                       "lastSuccessfulCollectionAt" = CASE WHEN $9 THEN $8 ELSE "lastSuccessfulCollectionAt" END,
                       "xapiAccountKind" = COALESCE($10, "xapiAccountKind"),
                       "xapiPoolId" = COALESCE($11, "xapiPoolId"),
                       "xapiMasterAddress" = COALESCE($12, "xapiMasterAddress"),
                       "xapiPoolHosts" = COALESCE($13, "xapiPoolHosts"),
                       "messageWatermark" = COALESCE($14, "messageWatermark"),
                       "updatedAt" = NOW(),
                       "version" = "version" + 1
                   WHERE "_id" = $1
                     AND "collectionProbeId" = $2
                     AND "deletedAt" IS NULL"#,
            )
            .bind(connection_id)
            .bind(probe_id)
            .bind(status)
            .bind(error_code)
            .bind(error_message)
            .bind(presented_cert)
            .bind(summary)
            .bind(collected_at)
            .bind(counts_as_successful)
            .bind(xapi_account_kind)
            .bind(xapi_pool_id)
            .bind(xapi_master_address)
            .bind(xapi_pool_hosts)
            .bind(xapi_watermark)
            .execute(&self.deps.pool)
            .await
            .map_err(db_err)?;

            if is_success && is_api_token_set {
                if let Some(reported_expires_at) = extract_xcp_ng_token_expires_at(collection) {
                    record_xcp_ng_token_expiry_in_pg(
                        &self.deps.pool,
                        connection_id,
                        reported_expires_at,
                    )
                    .await
                    .map_err(db_err)?;
                }
            }
        } else {
            sqlx::query(
                r#"UPDATE "XcpNgConnection"
                   SET "lastCollectionAt" = $3,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1
                     AND "collectionProbeId" = $2
                     AND "deletedAt" IS NULL"#,
            )
            .bind(connection_id)
            .bind(probe_id)
            .bind(collected_at)
            .execute(&self.deps.pool)
            .await
            .map_err(db_err)?;
        }

        Ok(())
    }

    async fn ingest_xcp_ng_collection_telemetry(
        &self,
        ctx: &XcpNgCollectionContext<'_>,
    ) -> Result<(), HandlerError> {
        let XcpNgCollectionContext {
            project_id,
            connection_id,
            probe_id,
            connection_name,
            collection,
            is_xapi,
            is_success,
            is_current,
            collected_at,
        } = *ctx;
        let mut env_warnings = Vec::new();
        let telemetry_disabled = self.deps.env.parse_switch(
            "DISABLE_TELEMETRY_INGESTION",
            false,
            false,
            &mut env_warnings,
        );
        if telemetry_disabled {
            return Ok(());
        }

        let connection_source = if is_xapi {
            XcpNgEventSource::Xapi
        } else {
            XcpNgEventSource::XenOrchestra
        };
        let xo_name_opt =
            (connection_source == XcpNgEventSource::XenOrchestra).then_some(connection_name);
        let resource_metrics = collection
            .get("resourceMetrics")
            .and_then(Value::as_array)
            .map(Vec::as_slice);
        let source_id = format!("probe-xcp-ng:{connection_id}");

        if is_success {
            let reported_pools = read_reported_pools(resource_metrics);
            let assignment = assign_pools_to_connection_pg(
                &self.deps.pool,
                &self.deps.service,
                project_id,
                connection_id,
                connection_name,
                connection_source,
                &reported_pools,
            )
            .await
            .map_err(HandlerError::Failed)?;

            if is_current && !assignment.warnings.is_empty() {
                append_xcp_ng_connection_warnings(
                    &self.deps.pool,
                    connection_id,
                    &assignment.warnings,
                )
                .await
                .map_err(db_err)?;
            }

            let metrics_payload =
                prepare_probe_metrics(resource_metrics, xo_name_opt, &assignment.pool_ids_to_keep);
            if metrics_payload.resource_count > 0 {
                let Some(importer) = self.deps.telemetry_importer.as_deref() else {
                    return Err(HandlerError::Failed(
                        "XCP-ng metrics were not queued: telemetry importer is not configured"
                            .to_string(),
                    ));
                };
                importer
                    .import_metrics(
                        project_id,
                        &source_id,
                        &json!({ "resourceMetrics": metrics_payload.resource_metrics }),
                    )
                    .await
                    .map_err(HandlerError::Failed)?;
            }

            let parsed_events: Option<XcpNgEventsReport> = collection
                .get("events")
                .filter(|v| v.is_object())
                .and_then(|v| serde_json::from_value(v.clone()).ok());
            let parsed_messages: Option<Vec<XcpNgPoolMessage>> = collection
                .get("messages")
                .filter(|v| v.is_array())
                .and_then(|v| serde_json::from_value(v.clone()).ok());
            let parsed_pool_states: Option<Vec<XcpNgPoolState>> = collection
                .get("poolStates")
                .filter(|v| v.is_array())
                .and_then(|v| serde_json::from_value(v.clone()).ok());
            let parsed_cleared: Option<Vec<String>> = collection
                .get("xapiClearedMessageIds")
                .filter(|v| v.is_array())
                .and_then(|v| serde_json::from_value(v.clone()).ok());

            let queue = XcpNgTelemetryImporterQueue {
                importer: self.deps.telemetry_importer.as_deref(),
                source_id: source_id.clone(),
            };
            let pg_pools = PgXcpNgProbeEventsPools::new(self.deps.pool.clone());
            let pg_store = PgXcpNgPoolEventsStore::new(self.deps.pool.clone());
            let outcome = ingest_probe_events(
                XcpNgProbeEventsIngestInput {
                    project_id,
                    connection_type: connection_source,
                    connection_name: xo_name_opt,
                    events: parsed_events.as_ref(),
                    xapi_messages: parsed_messages.as_deref(),
                    xapi_pool_states: parsed_pool_states.as_deref(),
                    xapi_cleared_message_ids: parsed_cleared.as_deref(),
                    pool_ids_to_keep: &assignment.pool_ids_to_keep,
                    now: collected_at,
                },
                &queue,
                &pg_pools,
                &pg_store,
            )
            .await
            .map_err(HandlerError::Failed)?;

            tracing::debug!(
                xcp_ng_connection_id = %connection_id,
                probe_id = %probe_id,
                queued_resources = metrics_payload.resource_count,
                delivered_records = outcome.record_count,
                derived_pools = outcome.derived_pool_count,
                "Processed XCP-ng collection report"
            );
        } else if is_current && resource_metrics.is_some_and(|m| !m.is_empty()) {
            let reported_ids = read_reported_pool_ids(resource_metrics);
            let pool_ids_to_keep = find_pool_identifiers_read_by_connection_pg(
                &self.deps.pool,
                project_id,
                connection_id,
                &reported_ids,
            )
            .await
            .map_err(HandlerError::Failed)?;

            let stale = prepare_stale_markers(resource_metrics, xo_name_opt, &pool_ids_to_keep);
            if stale.resource_count > 0 {
                let Some(importer) = self.deps.telemetry_importer.as_deref() else {
                    return Err(HandlerError::Failed(
                        "XCP-ng stale markers were not queued: telemetry importer is not configured"
                            .to_string(),
                    ));
                };
                importer
                    .import_metrics(
                        project_id,
                        &source_id,
                        &json!({ "resourceMetrics": stale.resource_metrics }),
                    )
                    .await
                    .map_err(HandlerError::Failed)?;
            }
        }

        Ok(())
    }

    pub(super) async fn handle_xcp_ng_collection(
        &self,
        probe_id: Uuid,
        body: &Value,
    ) -> Result<(), HandlerError> {
        let collection = body.get("collection").unwrap_or(body);
        let Some(connection_id) = parse_uuid_field(collection, "xcpNgConnectionId") else {
            return Ok(());
        };

        let row = sqlx::query(
            r#"SELECT c."projectId", c."name", c."connectionType",
                      c."collectionSettingsVersion", c."isApiTokenSet",
                      pr."isGlobalProbe", pr."projectId" AS "probeProjectId"
               FROM "XcpNgConnection" c
               INNER JOIN "Probe" pr ON c."collectionProbeId" = pr."_id"
               WHERE c."_id" = $1
                 AND c."collectionProbeId" = $2
                 AND c."deletedAt" IS NULL
                 AND pr."deletedAt" IS NULL"#,
        )
        .bind(connection_id)
        .bind(probe_id)
        .fetch_optional(&self.deps.pool)
        .await
        .map_err(db_err)?;

        let Some(row) = row else {
            return Ok(());
        };

        let project_id: Uuid = row.try_get("projectId").map_err(db_err)?;
        let connection_name: String = row
            .try_get::<Option<String>, _>("name")
            .map_err(db_err)?
            .unwrap_or_default();
        let connection_type: String = row
            .try_get::<Option<String>, _>("connectionType")
            .map_err(db_err)?
            .unwrap_or_else(|| "XenOrchestra".to_string());
        let stored_settings_version: i32 = row
            .try_get::<Option<i32>, _>("collectionSettingsVersion")
            .map_err(db_err)?
            .unwrap_or(0);
        let is_api_token_set: bool = row
            .try_get::<Option<bool>, _>("isApiTokenSet")
            .map_err(db_err)?
            .unwrap_or(false);
        let is_global_probe: bool = row
            .try_get::<Option<bool>, _>("isGlobalProbe")
            .map_err(db_err)?
            .unwrap_or(false);
        let probe_project_id: Option<Uuid> = row.try_get("probeProjectId").map_err(db_err)?;

        // Tenancy check matching XcpNgCollectionSettings.getProbeRefusal.
        let allowed_probe = if is_global_probe {
            !self.deps.billing_enabled
        } else {
            probe_project_id == Some(project_id)
        };
        if !allowed_probe {
            return Ok(());
        }

        let (status, counts_as_successful) =
            resolve_agentless_collection_status(ProbeIngestQueueKind::XcpNgCollection, collection);
        let is_success = status == "Succeeded";
        let settings_version = collection
            .get("settingsVersion")
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok());
        let is_current = settings_version.is_none_or(|v| v == stored_settings_version);
        let collected_at = collection
            .get("collectedAt")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map_or_else(Utc::now, |dt| dt.with_timezone(&Utc));
        let is_xapi = connection_type == "Xapi";
        let collection_ctx = XcpNgCollectionContext {
            project_id,
            connection_id,
            probe_id,
            connection_name: &connection_name,
            collection,
            is_xapi,
            is_success,
            is_current,
            collected_at,
        };

        self.persist_xcp_ng_collection_status(
            &collection_ctx,
            status,
            counts_as_successful,
            is_api_token_set,
        )
        .await?;

        self.ingest_xcp_ng_collection_telemetry(&collection_ctx)
            .await
    }

    pub(super) async fn update_xcp_ng_token_expiry_from_test(
        &self,
        probe_id: Uuid,
        body: &Value,
    ) -> Result<(), HandlerError> {
        let result = body.get("result").unwrap_or(body);
        let Some(reported_expires_at) = extract_xcp_ng_token_expires_at(result) else {
            return Ok(());
        };
        let connection_id =
            if let Some(test_id) = parse_uuid_field(result, "xcpNgConnectionTestId") {
                let from_test: Option<Option<Uuid>> = sqlx::query_scalar(
                    r#"SELECT "xcpNgConnectionId"
                   FROM "XcpNgConnectionTest"
                   WHERE "_id" = $1
                     AND "probeId" = $2
                     AND "deletedAt" IS NULL"#,
                )
                .bind(test_id)
                .bind(probe_id)
                .fetch_optional(&self.deps.pool)
                .await
                .map_err(db_err)?;
                from_test.flatten()
            } else {
                None
            }
            .or_else(|| parse_uuid_field(result, "xcpNgConnectionId"));

        let Some(connection_id) = connection_id else {
            return Ok(());
        };
        record_xcp_ng_token_expiry_in_pg(&self.deps.pool, connection_id, reported_expires_at)
            .await
            .map_err(db_err)?;
        Ok(())
    }

    pub(super) async fn handle_openstack_checks(
        &self,
        probe_id: Uuid,
        body: &Value,
    ) -> Result<(), HandlerError> {
        let report = body.get("report").unwrap_or(body);
        let check_id = parse_uuid_field(report, "openStackCloudCheckId");
        let cloud_id = parse_uuid_field(report, "openStackCloudId");
        if check_id.is_none() && cloud_id.is_none() {
            return Ok(());
        }
        let kind = report.get("kind").and_then(Value::as_str).unwrap_or("api");
        let succeeded = report
            .get("succeeded")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let checked_at = report
            .get("checkedAt")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map_or_else(Utc::now, |dt| dt.with_timezone(&Utc));
        let error_message = if succeeded {
            None
        } else {
            report
                .get("errorMessage")
                .and_then(Value::as_str)
                .map(|s| clip_chars(s, MAX_STATUS_MESSAGE_CHARS))
        };

        let where_clause = if check_id.is_some() {
            r#""_id" = $1 AND "probeId" = $2 AND "deletedAt" IS NULL"#
        } else {
            r#""openStackCloudId" = $1 AND "probeId" = $2 AND "deletedAt" IS NULL"#
        };
        let target_id = match check_id.or(cloud_id) {
            Some(id) => id,
            None => return Ok(()),
        };

        if kind == "lifecycle" {
            let runs = report.get("runs").filter(|v| !v.is_null());
            let sql = format!(
                r#"UPDATE "OpenStackCloudCheck"
                   SET "lastLifecycleCheckAt" = $3,
                       "lifecycleRecords" = COALESCE($4, "lifecycleRecords"),
                       "nextLifecycleCheckAt" = $3 + make_interval(mins => GREATEST(COALESCE("lifecycleCheckIntervalInMinutes", 60), 1)::int),
                       "lifecycleRunRequestedAt" = NULL,
                       "checkError" = $5,
                       "updatedAt" = NOW(),
                       "version" = "version" + 1
                   WHERE {where_clause}"#,
            );
            sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(target_id)
                .bind(probe_id)
                .bind(checked_at)
                .bind(runs)
                .bind(error_message)
                .execute(&self.deps.pool)
                .await
                .map_err(db_err)?;
        } else {
            let api_result = json!({
                "succeeded": succeeded,
                "durationMs": report.get("durationMs").and_then(Value::as_u64),
                "checkedAt": checked_at.to_rfc3339(),
                "errorCode": report.get("errorCode").and_then(Value::as_str),
                "errorMessage": error_message,
                "runs": report.get("runs"),
            });
            let sql = format!(
                r#"UPDATE "OpenStackCloudCheck"
                   SET "lastApiCheckAt" = $3,
                       "apiCheckResult" = $4,
                       "nextApiCheckAt" = $3 + make_interval(mins => GREATEST(COALESCE("apiCheckIntervalInMinutes", 5), 1)::int),
                       "checkError" = $5,
                       "updatedAt" = NOW(),
                       "version" = "version" + 1
                   WHERE {where_clause}"#,
            );
            sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(target_id)
                .bind(probe_id)
                .bind(checked_at)
                .bind(api_result)
                .bind(error_message)
                .execute(&self.deps.pool)
                .await
                .map_err(db_err)?;
        }
        Ok(())
    }

    pub(super) async fn handle_data_security(
        &self,
        probe_id: Uuid,
        body: &Value,
    ) -> Result<(), HandlerError> {
        let result = body.get("result").filter(|v| v.is_object()).unwrap_or(body);
        let Some(data_store_id) = parse_uuid_field(body, "dataStoreId")
            .or_else(|| parse_uuid_field(result, "dataStoreId"))
        else {
            return Ok(());
        };
        let store_row: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "projectId" FROM "DataStore"
               WHERE "_id" = $1 AND "scanProbeId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(data_store_id)
        .bind(probe_id)
        .fetch_optional(&self.deps.pool)
        .await
        .map_err(db_err)?;
        let Some(project_id) = store_row else {
            return Ok(());
        };

        let (scan_status, counts_as_successful) = resolve_data_probe_status(body);
        let error_message = body
            .get("error")
            .or_else(|| body.get("errorMessage"))
            .or_else(|| result.get("error"))
            .or_else(|| result.get("errorMessage"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| clip_chars(s, MAX_STATUS_MESSAGE_CHARS));
        let started_at = body
            .get("startedAt")
            .or_else(|| result.get("startedAt"))
            .or_else(|| result.get("scannedAt"))
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map_or_else(Utc::now, |dt| dt.with_timezone(&Utc));
        let finished_at = result
            .get("scannedAt")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map_or_else(Utc::now, |dt| dt.with_timezone(&Utc));
        let findings = extract_data_security_findings(body);
        let findings_found = i32::try_from(findings.len()).unwrap_or(i32::MAX);
        let scan_id = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "DataSecurityScan" (
                   "_id", "projectId", "dataStoreId", "probeId", "kind", "status",
                   "startedAt", "finishedAt", "findingsFound", "errorMessage",
                   "version", "createdAt", "updatedAt"
               ) VALUES (
                   $1, $2, $3, $4, 'Content', $5,
                   $6, $7, $8, $9,
                   1, NOW(), NOW()
               )"#,
        )
        .bind(scan_id)
        .bind(project_id)
        .bind(data_store_id)
        .bind(probe_id)
        .bind(scan_status)
        .bind(started_at)
        .bind(finished_at)
        .bind(findings_found)
        .bind(error_message.as_deref())
        .execute(&self.deps.pool)
        .await
        .map_err(db_err)?;

        if counts_as_successful {
            for finding in &findings {
                let existing_id: Option<Uuid> = sqlx::query_scalar(
                    r#"SELECT "_id" FROM "DataStoreFinding"
                       WHERE "dataStoreId" = $1 AND "findingKey" = $2 AND "deletedAt" IS NULL
                       LIMIT 1"#,
                )
                .bind(data_store_id)
                .bind(&finding.finding_key)
                .fetch_optional(&self.deps.pool)
                .await
                .map_err(db_err)?;

                if let Some(fid) = existing_id {
                    sqlx::query(
                        r#"UPDATE "DataStoreFinding"
                           SET "lastScanId" = $2,
                               "lastSeenAt" = $3,
                               "fixedAt" = NULL,
                               "updatedAt" = NOW(),
                               "version" = "version" + 1
                           WHERE "_id" = $1"#,
                    )
                    .bind(fid)
                    .bind(scan_id)
                    .bind(finished_at)
                    .execute(&self.deps.pool)
                    .await
                    .map_err(db_err)?;
                } else {
                    sqlx::query(
                        r#"INSERT INTO "DataStoreFinding" (
                               "_id", "projectId", "dataStoreId", "findingKey",
                               "location", "locationKind", "dataTypeId", "dataCategory", "dataTypeName",
                               "lastScanId", "firstSeenAt", "lastSeenAt",
                               "version", "createdAt", "updatedAt"
                           ) VALUES (
                               $1, $2, $3, $4,
                               $5, $6, $7, $8, $9,
                               $10, $11, $11,
                               1, NOW(), NOW()
                           )"#,
                    )
                    .bind(Uuid::new_v4())
                    .bind(project_id)
                    .bind(data_store_id)
                    .bind(&finding.finding_key)
                    .bind(&finding.location)
                    .bind(&finding.location_kind)
                    .bind(&finding.data_type_id)
                    .bind(&finding.data_category)
                    .bind(&finding.data_type_name)
                    .bind(scan_id)
                    .bind(finished_at)
                    .execute(&self.deps.pool)
                    .await
                    .map_err(db_err)?;
                }
            }
        }

        let total_findings: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "DataStoreFinding"
               WHERE "dataStoreId" = $1 AND "deletedAt" IS NULL AND "fixedAt" IS NULL"#,
        )
        .bind(data_store_id)
        .fetch_one(&self.deps.pool)
        .await
        .map_err(db_err)?;
        let total_findings_i32 = i32::try_from(total_findings).unwrap_or(i32::MAX);
        let next_scan = finished_at + ChronoDuration::hours(24);

        sqlx::query(
            r#"UPDATE "DataStore"
               SET "contentScannedAt" = $2,
                   "contentScanStatus" = $3,
                   "findingCount" = $4,
                   "nextContentScanAt" = $5,
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(data_store_id)
        .bind(finished_at)
        .bind(scan_status)
        .bind(total_findings_i32)
        .bind(next_scan)
        .execute(&self.deps.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }

    pub(super) async fn handle_data_observability(
        &self,
        probe_id: Uuid,
        body: &Value,
    ) -> Result<(), HandlerError> {
        let result = body.get("result").unwrap_or(body);
        let Some(data_store_id) = parse_uuid_field(result, "dataStoreId") else {
            return Ok(());
        };
        let exists = sqlx::query(
            r#"SELECT "_id" FROM "DataStore"
               WHERE "_id" = $1 AND "scanProbeId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(data_store_id)
        .bind(probe_id)
        .fetch_optional(&self.deps.pool)
        .await
        .map_err(db_err)?;
        if exists.is_none() {
            return Ok(());
        }

        let (status, counts_as_successful) = resolve_data_probe_status(result);
        let snapshot = result.get("snapshot").filter(|v| v.is_object());
        let collected_at = result
            .get("collectedAt")
            .or_else(|| snapshot.and_then(|s| s.get("collectedAt")))
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map_or_else(Utc::now, |dt| dt.with_timezone(&Utc));
        let message = if status == "Succeeded" {
            None
        } else {
            result
                .get("error")
                .or_else(|| result.get("errorMessage"))
                .and_then(Value::as_str)
                .map(|s| clip_chars(s, MAX_STATUS_MESSAGE_CHARS))
        };
        let asset_count = result
            .get("tables")
            .or_else(|| snapshot.and_then(|s| s.get("tables")))
            .and_then(Value::as_array)
            .and_then(|arr| i32::try_from(arr.len()).ok());
        let next_collection = collected_at + ChronoDuration::minutes(15);

        sqlx::query(
            r#"UPDATE "DataStore"
               SET "tableHealthAttemptedAt" = $2,
                   "tableHealthCollectedAt" = CASE WHEN $3 THEN $2 ELSE "tableHealthCollectedAt" END,
                   "tableHealthStatus" = $4,
                   "tableHealthMessage" = $5,
                   "tableHealthAssetCount" = COALESCE($6, "tableHealthAssetCount"),
                   "nextTableHealthCollectionAt" = $7,
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(data_store_id)
        .bind(collected_at)
        .bind(counts_as_successful)
        .bind(status)
        .bind(message)
        .bind(asset_count)
        .bind(next_collection)
        .execute(&self.deps.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }
}
