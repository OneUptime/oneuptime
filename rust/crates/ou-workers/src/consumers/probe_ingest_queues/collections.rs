//! What a probe found at a host, a vCenter, an address of storage arrays or an OpenStack cloud
//! that it collects: how the collection went is kept with the record, and what it read is stored
//! as an agent's telemetry is.

use super::readings::{decoded, room_for, Names};
use super::*;
use crate::executors::support::TelemetryImporter;
use ou_telemetry::correlation::canonicalize_entity_value;
use ou_telemetry::otlp_codec::{decode_logs_json, decode_metrics_json};

/// Where the collections of one kind of record are kept, and what a report calls the record.
#[derive(Debug, Clone, Copy)]
pub(super) struct CollectionTarget {
    table: &'static str,
    id_field: &'static str,
    /// Holds for what a probe collects, in SQL: an agent may send the others.
    is_by_probe: &'static str,
    error_column: &'static str,
    /// Where the certificate or host key is kept that the probe did not trust.
    presented_column: &'static str,
    /// What its readings are named by, and the operating system a host is known to run, in SQL.
    named_by: &'static str,
}

pub(super) const HOSTS: CollectionTarget = CollectionTarget {
    table: "Host",
    id_field: "hostId",
    is_by_probe: r#"r."collectionMethod" = 'Probe'"#,
    error_column: "collectionErrorMessage",
    presented_column: "presentedIdentity",
    named_by: r#"r."hostIdentifier", r."osType""#,
};

pub(super) const VCENTERS: CollectionTarget = CollectionTarget {
    table: "VMwareVCenter",
    id_field: "vmwareVCenterId",
    is_by_probe: r#"r."collectionMethod" = 'Probe'"#,
    error_column: "collectionError",
    presented_column: "presentedCertificate",
    named_by: r#"r."name", NULL::varchar"#,
};

pub(super) const STORAGE_ARRAYS: CollectionTarget = CollectionTarget {
    table: "StorageArrayConnection",
    id_field: "storageArrayConnectionId",
    is_by_probe: "TRUE",
    error_column: "collectionError",
    presented_column: "presentedCertificate",
    named_by: r#"r."storageSystem", NULL::varchar"#,
};

pub(super) const OPENSTACK_CLOUDS: CollectionTarget = CollectionTarget {
    table: "OpenStackCloud",
    id_field: "openStackCloudId",
    is_by_probe: r#"r."collectionMethod" = 'Probe'"#,
    error_column: "collectionError",
    presented_column: "presentedCertificate",
    named_by: r#"r."name", NULL::varchar"#,
};

const MAX_ERROR_CODE: usize = 100;
/// The most that is kept of each text of a certificate or host key.
const MAX_PRESENTED_TEXT: usize = 1_000;

/// The project of a record, and what its [`CollectionTarget::named_by`] says.
type Collected = (Uuid, String, Option<String>);

/// How a collection went, as its report says.
struct Outcome {
    status: &'static str,
    /// In full or in part.
    has_succeeded: bool,
    error_code: Option<String>,
    error: Option<String>,
    presented: Option<Value>,
    summary: Option<Value>,
    /// The settings it was collected with. A probe that does not say has the current ones.
    settings_version: Option<i64>,
}

impl Outcome {
    fn of(kind: ProbeIngestQueueKind, target: &CollectionTarget, report: &Value) -> Self {
        let (status, has_succeeded) = resolve_agentless_collection_status(kind, report);
        let is_host = kind == ProbeIngestQueueKind::HostCollection;
        let (unknown_code, unknown_error) = if is_host {
            ("Unknown", "Agentless host collection failed.")
        } else {
            ("Internal", "The probe hit an unexpected error")
        };
        let said = |field: &str, max: usize, unknown: &str| {
            let said = report.get(field).and_then(Value::as_str);
            let said = said.map(|text| clip_chars(text, max));
            said.filter(|text| !text.is_empty())
                .unwrap_or_else(|| unknown.to_string())
        };
        let (mut error_code, mut error, mut shown) = (None, None, None);
        if status != "Succeeded" {
            let code = said("errorCode", MAX_ERROR_CODE, unknown_code);
            if is_host || matches!(code.as_str(), "UntrustedCertificate" | "CertificateChanged") {
                shown = report.get(target.presented_column).and_then(presented);
            }
            error_code = Some(code);
            error = Some(said(
                "errorMessage",
                MAX_STATUS_MESSAGE_CHARS,
                unknown_error,
            ));
        }
        let summary = report.get("summary").filter(|summary| !summary.is_null());
        Self {
            status,
            has_succeeded,
            error_code,
            error,
            presented: shown,
            summary: summary.map(|summary| match summary {
                Value::String(text) => {
                    json!({ "message": clip_chars(text, MAX_STATUS_MESSAGE_CHARS) })
                }
                other => other.clone(),
            }),
            settings_version: report.get("settingsVersion").and_then(Value::as_i64),
        }
    }
}

/// A certificate or host key as the page shows it before somebody trusts it. `None` for one
/// without a SHA-256 fingerprint, which is what is trusted.
fn presented(sent: &Value) -> Option<Value> {
    let sent = sent.as_object()?;
    let fingerprint = sent.get("fingerprint256")?.as_str()?.replace(':', "");
    if fingerprint.len() != 64 || !fingerprint.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let kept = sent.iter().map(|(field, value)| match value {
        Value::String(text) => (field.clone(), json!(clip_chars(text, MAX_PRESENTED_TEXT))),
        other => (field.clone(), other.clone()),
    });
    Some(Value::Object(kept.collect()))
}

/// What a probe found out about a host that answered. What it does not say stays as it was.
#[derive(Default)]
struct HostFacts {
    os_type: Option<String>,
    os_version: Option<String>,
    arch: Option<String>,
    ip_addresses: Option<String>,
    cpu_cores: Option<i32>,
    memory_bytes: Option<i64>,
}

impl HostFacts {
    fn of(summary: &Value) -> Self {
        let text = |field: &str, max: usize| {
            let said = summary.get(field).and_then(Value::as_str);
            said.map(|text| clip_chars(text, max))
                .filter(|text| !text.is_empty())
        };
        let count = |field: &str| {
            let said = summary.get(field).and_then(Value::as_i64);
            said.filter(|count| *count > 0)
        };
        let addresses = summary.get("ipAddresses").and_then(Value::as_array);
        let addresses: Vec<&str> = addresses
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        Self {
            os_type: text("osType", 100),
            os_version: text("osDescription", 500).or_else(|| text("osVersion", 500)),
            arch: text("arch", 100),
            ip_addresses: (!addresses.is_empty()).then(|| addresses.join(", ")),
            cpu_cores: count("cpuCores").and_then(|cores| i32::try_from(cores).ok()),
            memory_bytes: count("totalMemoryBytes"),
        }
    }
}

impl ProbeIngestQueueConsumer {
    /// Keeps how a collection went and stores what it read, while the record is one that this
    /// probe collects.
    pub(super) async fn handle_collection(
        &self,
        probe_id: Uuid,
        body: &Value,
        target: &CollectionTarget,
    ) -> Result<(), HandlerError> {
        let report = body.get("collection").unwrap_or(body);
        let Some(id) = parse_uuid_field(report, target.id_field) else {
            return Ok(());
        };
        let _room = room_for(report).await?;
        let outcome = Outcome::of(self.kind, target, report);
        let mut collected = self.record_outcome(probe_id, id, target, &outcome).await?;
        if collected.is_none() {
            // Its settings were changed since, and the status is that of the new ones. What was
            // read is good all the same, but for a host, which can be another machine by now.
            collected = self
                .record_outdated(probe_id, id, target)
                .await?
                .filter(|_| self.kind != ProbeIngestQueueKind::HostCollection);
        }
        let Some(collected) = collected else {
            tracing::debug!(
                table = target.table, %id, %probe_id,
                "Left out what a probe collected that does not collect this (any more)"
            );
            return Ok(());
        };
        // A cloud's readings say which of its services did not answer.
        if outcome.has_succeeded || self.kind == ProbeIngestQueueKind::OpenStackCollection {
            self.store_readings(id, report, collected).await?;
        }
        Ok(())
    }

    /// Keeps `outcome` with the record. `None` where this probe does not collect it, or not with
    /// these settings.
    async fn record_outcome(
        &self,
        probe_id: Uuid,
        id: Uuid,
        target: &CollectionTarget,
        outcome: &Outcome,
    ) -> Result<Option<Collected>, HandlerError> {
        let is_host = self.kind == ProbeIngestQueueKind::HostCollection;
        // What a host showed stays while its collections fail, for whatever reason.
        let (presented, of_a_host) = if is_host {
            (
                r#"CASE WHEN $4 <> 'Succeeded' THEN COALESCE($7, r."presentedIdentity") END"#,
                r#""collectionClaimedAt" = NULL,
                   "collectionClaimedByProbeId" = NULL,
                   "lastSeenAt" = CASE WHEN $9 THEN NOW() ELSE r."lastSeenAt" END,
                   "otelCollectorStatus" = CASE WHEN $9 THEN 'connected' ELSE r."otelCollectorStatus" END,
                   "osType" = COALESCE($11, r."osType"),
                   "osVersion" = COALESCE($12, r."osVersion"),
                   "hostArch" = COALESCE($13, r."hostArch"),
                   "hostIpAddresses" = COALESCE($14, r."hostIpAddresses"),
                   "cpuCores" = COALESCE($15, r."cpuCores"),
                   "totalMemoryBytes" = COALESCE($16, r."totalMemoryBytes"),"#,
            )
        } else {
            ("$7", "")
        };
        // The next time is set as a probe takes the work: a report only stops the collections
        // that a person has to look at first, and starts one that has no next time.
        let sql = format!(
            r#"UPDATE "{table}" AS r
               SET "collectionStatus" = $4,
                   "collectionErrorCode" = $5,
                   "{error_column}" = $6,
                   "{presented_column}" = {presented},
                   "collectionSummary" = COALESCE($8, r."collectionSummary"),
                   "lastCollectionAt" = NOW(),
                   "lastSuccessfulCollectionAt" =
                       CASE WHEN $9 THEN NOW() ELSE r."lastSuccessfulCollectionAt" END,
                   "nextCollectionAt" = CASE WHEN $4 IN ('AuthFailed', 'UntrustedIdentity') THEN NULL
                       ELSE COALESCE(r."nextCollectionAt", NOW() + make_interval(
                           mins => GREATEST(COALESCE(r."collectionIntervalInMinutes", 2), 1))) END,
                   {of_a_host}
                   "updatedAt" = NOW(),
                   "version" = r."version" + 1
               {of_the_probe}
                 AND ($10::bigint IS NULL OR r."collectionSettingsVersion" = $10)
               RETURNING r."projectId", {named_by}"#,
            table = target.table,
            error_column = target.error_column,
            presented_column = target.presented_column,
            of_the_probe = of_the_probe(target),
            named_by = target.named_by,
        );
        let mut query = sqlx::query_as::<sqlx::Postgres, Collected>(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(probe_id)
            .bind(self.deps.billing_enabled)
            .bind(outcome.status)
            .bind(outcome.error_code.as_deref())
            .bind(outcome.error.as_deref())
            .bind(outcome.presented.as_ref())
            .bind(outcome.summary.as_ref())
            .bind(outcome.has_succeeded)
            .bind(outcome.settings_version);
        if is_host {
            let summary = outcome.summary.as_ref().filter(|_| outcome.has_succeeded);
            let facts = summary.map(HostFacts::of).unwrap_or_default();
            query = query
                .bind(facts.os_type)
                .bind(facts.os_version)
                .bind(facts.arch)
                .bind(facts.ip_addresses)
                .bind(facts.cpu_cores)
                .bind(facts.memory_bytes);
        }
        query.fetch_optional(&self.deps.pool).await.map_err(db_err)
    }

    /// Notes that a record was collected with settings it no longer has. `None` where this probe
    /// does not collect it.
    async fn record_outdated(
        &self,
        probe_id: Uuid,
        id: Uuid,
        target: &CollectionTarget,
    ) -> Result<Option<Collected>, HandlerError> {
        let noted = match self.kind {
            ProbeIngestQueueKind::HostCollection => {
                r#""collectionClaimedAt" = NULL, "collectionClaimedByProbeId" = NULL"#
            }
            _ => r#""lastCollectionAt" = NOW()"#,
        };
        let sql = format!(
            r#"UPDATE "{table}" AS r SET {noted}, "updatedAt" = NOW()
               {of_the_probe}
               RETURNING r."projectId", {named_by}"#,
            table = target.table,
            of_the_probe = of_the_probe(target),
            named_by = target.named_by,
        );
        sqlx::query_as::<sqlx::Postgres, Collected>(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(probe_id)
            .bind(self.deps.billing_enabled)
            .fetch_optional(&self.deps.pool)
            .await
            .map_err(db_err)
    }

    /// Hands what a probe read to the project's ingest, each resource under the name it has in
    /// OneUptime.
    async fn store_readings(
        &self,
        id: Uuid,
        report: &Value,
        (project_id, name, os_type): Collected,
    ) -> Result<(), HandlerError> {
        let (mut metrics, metrics_bytes) = decoded(
            report,
            "resourceMetrics",
            decode_metrics_json,
            |all, one| all.resource_metrics.extend(one.resource_metrics),
        )?;
        let (mut logs, logs_bytes) =
            decoded(report, "resourceLogs", decode_logs_json, |all, one| {
                all.resource_logs.extend(one.resource_logs);
            })?;
        let names = match self.kind {
            ProbeIngestQueueKind::HostCollection => Names::Host {
                name: canonicalize_entity_value(&name),
                os_type: os_type.map(|os_type| os_type.to_lowercase()),
            },
            ProbeIngestQueueKind::StorageArrayCollection => {
                Names::of_storage_arrays(&self.deps.pool, project_id, name, &metrics)
                    .await
                    .map_err(db_err)?
            }
            ProbeIngestQueueKind::VmwareCollection => Names::One("vmware.vcenter.name", name),
            _ => Names::One("openstack.cloud.name", name),
        };
        metrics
            .resource_metrics
            .retain_mut(|readings| names.put_on(&mut readings.resource));
        logs.resource_logs
            .retain_mut(|logs| names.put_on(&mut logs.resource));
        if metrics.resource_metrics.is_empty() && logs.resource_logs.is_empty() {
            return Ok(());
        }
        let Some(importer) = self.importer()? else {
            return Ok(());
        };
        let source = self.kind.queue_name().trim_end_matches("-collection");
        let source = format!("{source}:{id}");
        if !metrics.resource_metrics.is_empty() {
            importer
                .import_decoded_metrics(project_id, &source, &metrics, metrics_bytes)
                .await
                .map_err(HandlerError::Failed)?;
        }
        // After the readings: when a job runs again, those only repeat what they said.
        if !logs.resource_logs.is_empty() {
            importer
                .import_decoded_logs(project_id, &source, &logs, logs_bytes)
                .await
                .map_err(HandlerError::Failed)?;
        }
        Ok(())
    }

    /// Where readings go. `None` in an installation that is set to take no telemetry.
    pub(super) fn importer(&self) -> Result<Option<&dyn TelemetryImporter>, HandlerError> {
        let env = &self.deps.env;
        if env.parse_switch("DISABLE_TELEMETRY_INGESTION", false, false, &mut Vec::new()) {
            return Ok(None);
        }
        let importer = self.deps.telemetry_importer.as_deref();
        importer.map(Some).ok_or_else(|| {
            HandlerError::Failed(
                "What a probe read is not stored: telemetry importer is not configured".to_string(),
            )
        })
    }
}

/// Holds for the record `$1` while the probe `$2` collects it and may: a project's own probe, or
/// one of the installation's where nobody is billed (`$3`).
fn of_the_probe(target: &CollectionTarget) -> String {
    format!(
        r#"FROM "Probe" AS probe
               WHERE r."_id" = $1 AND r."collectionProbeId" = $2 AND r."deletedAt" IS NULL
                 AND {is_by_probe}
                 AND probe."_id" = $2 AND probe."deletedAt" IS NULL
                 AND CASE WHEN probe."isGlobalProbe" THEN NOT $3
                          ELSE probe."projectId" = r."projectId" END"#,
        is_by_probe = target.is_by_probe,
    )
}
