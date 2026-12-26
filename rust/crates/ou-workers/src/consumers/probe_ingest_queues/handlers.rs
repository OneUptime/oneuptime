//! Connection test, XCP-ng, and OpenStack handlers.

use super::check_report::CheckReport;
use super::helpers::*;
use super::readings::{decoded, only_ends_of_series, reported_pools, room_for, Names};
use super::*;
use crate::cron::HandlerError;
use chrono::{DateTime, Utc};
use ou_model_hooks::xcp_ng_events::{
    assign_pools_to_connection_pg, find_pool_identifiers_read_by_connection_pg,
    ingest_probe_events, normalize_pool_identifier, PgXcpNgPoolEventsStore,
    PgXcpNgProbeEventsPools, XcpNgEventSource, XcpNgEventsReport, XcpNgPoolMessage, XcpNgPoolState,
    XcpNgProbeEventsIngestInput,
};
use ou_telemetry::otlp_codec::decode_metrics_json;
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
    /// When the saved API token expires, as an earlier collection read it.
    api_token_expires_at: Option<DateTime<Utc>>,
}

impl ProbeIngestQueueConsumer {
    /// What a probe found in a test of an XCP-ng connection. A test that uses the saved API token
    /// is made with the time at which that one expires (`fill_saved_secrets` of `ou-domain-core`).
    pub(super) async fn handle_xcp_ng_test(
        &self,
        probe_id: Uuid,
        body: &Value,
        target: ConnectionTestTarget,
    ) -> Result<(), HandlerError> {
        let mut result = body.get("result").unwrap_or(body).clone();
        let test_id = parse_uuid_field(&result, target.id_field);
        if let (Some(test_id), Some(summary)) = (test_id, result.get_mut("summary")) {
            let made_with: Option<Option<Value>> = sqlx::query_scalar(
                r#"SELECT "summary" FROM "XcpNgConnectionTest"
                   WHERE "_id" = $1 AND "probeId" = $2"#,
            )
            .bind(test_id)
            .bind(probe_id)
            .fetch_optional(&self.deps.pool)
            .await
            .map_err(db_err)?;
            let made_with = json!({ "summary": made_with.flatten() });
            let expires_at = extract_xcp_ng_token_expires_at(&made_with);
            *summary = with_an_expired_token_named(summary.take(), expires_at);
        }
        self.handle_connection_test(probe_id, &result, target).await
    }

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
            api_token_expires_at,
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
                    other => with_an_expired_token_named(other.clone(), api_token_expires_at),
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
            .bind(Utc::now())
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
            .bind(Utc::now())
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
            api_token_expires_at: _,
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
        let (mut metrics, bytes) = decoded(
            collection,
            "resourceMetrics",
            decode_metrics_json,
            |all, one| all.resource_metrics.extend(one.resource_metrics),
        )?;
        let reported_pools = reported_pools(&metrics);
        let source_id = format!("probe-xcp-ng:{connection_id}");

        if is_success {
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

            let names = Names::XcpNgPools {
                read_by_it: assignment.pool_ids_to_keep.clone(),
                xen_orchestra: xo_name_opt.map(str::to_string),
            };
            metrics
                .resource_metrics
                .retain_mut(|readings| names.put_on(&mut readings.resource));
            if !metrics.resource_metrics.is_empty() {
                let Some(importer) = self.deps.telemetry_importer.as_deref() else {
                    return Err(HandlerError::Failed(
                        "XCP-ng metrics were not queued: telemetry importer is not configured"
                            .to_string(),
                    ));
                };
                importer
                    .import_decoded_metrics(project_id, &source_id, &metrics, bytes)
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
                queued_resources = metrics.resource_metrics.len(),
                delivered_records = outcome.record_count,
                derived_pools = outcome.derived_pool_count,
                "Processed XCP-ng collection report"
            );
        } else if is_current && !reported_pools.is_empty() {
            let reported_ids: Vec<String> = reported_pools
                .into_iter()
                .map(|pool| pool.pool_identifier)
                .collect();
            let read_by_it = find_pool_identifiers_read_by_connection_pg(
                &self.deps.pool,
                project_id,
                connection_id,
                &reported_ids,
            )
            .await
            .map_err(HandlerError::Failed)?;

            let names = Names::XcpNgPools {
                read_by_it,
                xen_orchestra: xo_name_opt.map(str::to_string),
            };
            metrics.resource_metrics.retain_mut(|readings| {
                names.put_on(&mut readings.resource) && only_ends_of_series(readings)
            });
            if !metrics.resource_metrics.is_empty() {
                let Some(importer) = self.deps.telemetry_importer.as_deref() else {
                    return Err(HandlerError::Failed(
                        "XCP-ng stale markers were not queued: telemetry importer is not configured"
                            .to_string(),
                    ));
                };
                importer
                    .import_decoded_metrics(project_id, &source_id, &metrics, bytes)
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
        let _room = room_for(collection).await?;

        let row = sqlx::query(
            r#"SELECT c."projectId", c."name", c."connectionType",
                      c."collectionSettingsVersion", c."isApiTokenSet", c."apiTokenExpiresAt",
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
            api_token_expires_at: row.try_get("apiTokenExpiresAt").map_err(db_err)?,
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

    pub(super) async fn handle_openstack_checks(
        &self,
        probe_id: Uuid,
        body: &Value,
    ) -> Result<(), HandlerError> {
        let Some(report) = CheckReport::read(body.get("report").unwrap_or(body)) else {
            tracing::warn!(%probe_id, "A probe's report of an OpenStack check cannot be read");
            return Ok(());
        };
        self.keep_check_report(probe_id, report).await
    }
}
