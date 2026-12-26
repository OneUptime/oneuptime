//! What OneUptime knows about a store, read for its paperwork (Node's
//! `Server/Utils/AI/DataSecurity/RecordOfProcessingDossier.ts`, #10375, at `9d77202ce4e`).

use super::compliance_input::{
    AssessmentIssueRecord, ImpactAssessmentDossier, RecordAiProvider, RecordCopyDossier,
    RecordDossier, RecordEntry, RecordHost, RecordService, MAX_ASSESSMENT_FIXED_ISSUES,
    MAX_ASSESSMENT_OPEN_ISSUES, MAX_RECORD_AI_PROVIDERS, MAX_RECORD_HOSTS, MAX_RECORD_SERVICES,
};
use super::dossier::{jsonb_entries, read_access, read_copies, read_declared_code};
use super::input::{IssueRecord, StoreRecord};
use crate::data_security::record_of_processing::flow_kind;
use crate::data_security::store_telemetry_retention::{read_for_stores, TelemetryStoreRef};
use chrono::{DateTime, Duration, Utc};
use ou_ai::code_task::CodeTaskApiState;
use ou_db_pg::DbError;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// How far back an assessment looks for the fixes on a store's timeline
/// (`FIXED_ISSUES_WINDOW_IN_DAYS`).
pub const FIXED_ISSUES_WINDOW_IN_DAYS: i64 = 90;

/// The most flows of one kind one store's read takes (`MAX_FLOWS`).
const MAX_FLOWS: i64 = 200;

/// Store row as paperwork reads it (`PAPERWORK_STORE_SELECT`).
#[derive(Debug, Clone)]
pub struct PaperworkStore {
    /// Store id.
    pub id: Uuid,
    /// Allow-listed store fields for AI input.
    pub record: StoreRecord,
    /// Store description.
    pub description: Option<String>,
    /// Subject countries.
    pub subject_countries: Vec<String>,
    /// Service id (for telemetry stores).
    pub service_id: Option<Uuid>,
    /// Store key (for telemetry stores).
    pub store_key: Option<String>,
}

/// Flows read for a store's paperwork (`StoreFlowsRead`).
#[derive(Debug, Clone, Default)]
pub struct StoreFlowsRead {
    /// Services using the store.
    pub services: Vec<RecordService>,
    /// External hosts reached by those services.
    pub external_hosts: Vec<RecordHost>,
    /// AI providers reached by the store or those services.
    pub ai_providers: Vec<RecordAiProvider>,
}

fn texts(value: Option<Value>) -> Vec<String> {
    value
        .and_then(|v| v.as_array().cloned())
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// `RecordOfProcessingDossier.readStore`: reads allow-listed fields of one store, or returns
/// `BadData("This data store could not be found.")`.
pub async fn read_paperwork_store(
    pool: &PgPool,
    project_id: Uuid,
    data_store_id: Uuid,
) -> Result<PaperworkStore, DbError> {
    let row = sqlx::query(
        r#"SELECT "_id", "name", "description", "kind", "provider", "region", "environment",
                  "sensitivity", "sensitivityOverride", "providerResourceId", "dataTypeIds",
                  "dataCategories", "subjectCountries", "exposure", "isPublicByDesign",
                  "cloudTags", "posture", "estimatedRecords", "objectCount", "serviceId",
                  "storeKey"
           FROM "DataStore"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(data_store_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| DbError::Database(error.to_string()))?
    .ok_or_else(|| DbError::BadData("This data store could not be found.".to_string()))?;

    let id: Uuid = row
        .try_get("_id")
        .map_err(|e| DbError::Database(e.to_string()))?;
    let tags: Option<Value> = row
        .try_get("cloudTags")
        .map_err(|e| DbError::Database(e.to_string()))?;
    let records: Option<i64> = row
        .try_get("estimatedRecords")
        .map_err(|e| DbError::Database(e.to_string()))?;
    let objects: Option<i64> = row
        .try_get("objectCount")
        .map_err(|e| DbError::Database(e.to_string()))?;
    #[allow(clippy::cast_precision_loss)]
    let number = |value: Option<i64>| value.map(|v| v as f64);

    let record = StoreRecord {
        id: id.to_string(),
        name: row
            .try_get("name")
            .map_err(|e| DbError::Database(e.to_string()))?,
        kind: row
            .try_get("kind")
            .map_err(|e| DbError::Database(e.to_string()))?,
        provider: row
            .try_get("provider")
            .map_err(|e| DbError::Database(e.to_string()))?,
        region: row
            .try_get("region")
            .map_err(|e| DbError::Database(e.to_string()))?,
        environment: row
            .try_get("environment")
            .map_err(|e| DbError::Database(e.to_string()))?,
        sensitivity: row
            .try_get("sensitivity")
            .map_err(|e| DbError::Database(e.to_string()))?,
        sensitivity_override: row
            .try_get("sensitivityOverride")
            .map_err(|e| DbError::Database(e.to_string()))?,
        provider_resource_id: row
            .try_get("providerResourceId")
            .map_err(|e| DbError::Database(e.to_string()))?,
        data_type_ids: texts(
            row.try_get("dataTypeIds")
                .map_err(|e| DbError::Database(e.to_string()))?,
        ),
        data_categories: texts(
            row.try_get("dataCategories")
                .map_err(|e| DbError::Database(e.to_string()))?,
        ),
        exposure: row
            .try_get("exposure")
            .map_err(|e| DbError::Database(e.to_string()))?,
        is_public_by_design: row
            .try_get("isPublicByDesign")
            .map_err(|e| DbError::Database(e.to_string()))?,
        cloud_tags: tags
            .as_ref()
            .and_then(Value::as_object)
            .map(jsonb_entries)
            .unwrap_or_default(),
        posture: row
            .try_get("posture")
            .map_err(|e| DbError::Database(e.to_string()))?,
        estimated_records: number(records),
        object_count: number(objects),
    };

    Ok(PaperworkStore {
        id,
        record,
        description: row
            .try_get("description")
            .map_err(|e| DbError::Database(e.to_string()))?,
        subject_countries: texts(
            row.try_get("subjectCountries")
                .map_err(|e| DbError::Database(e.to_string()))?,
        ),
        service_id: row
            .try_get("serviceId")
            .map_err(|e| DbError::Database(e.to_string()))?,
        store_key: row
            .try_get("storeKey")
            .map_err(|e| DbError::Database(e.to_string()))?,
    })
}

/// `RecordOfProcessingDossier.readFlows`.
pub async fn read_store_flows(
    pool: &PgPool,
    project_id: Uuid,
    store_id: Uuid,
) -> Result<StoreFlowsRead, sqlx::Error> {
    let uses: Vec<(String, Option<Uuid>, Option<String>)> = sqlx::query_as(
        r#"SELECT "kind", "serviceId", "destination"
           FROM "DataSecurityFlow"
           WHERE "projectId" = $1
             AND "sourceDataStoreId" = $2
             AND "kind" = ANY($3)
             AND "deletedAt" IS NULL
           ORDER BY "callCount" DESC NULLS LAST
           LIMIT $4"#,
    )
    .bind(project_id)
    .bind(store_id)
    .bind([flow_kind::USES, flow_kind::AI_PROVIDER])
    .bind(MAX_FLOWS)
    .fetch_all(pool)
    .await?;

    let mut service_ids: Vec<Uuid> = Vec::new();
    let mut service_names: HashMap<Uuid, String> = HashMap::new();
    let mut ai_providers: Vec<RecordAiProvider> = Vec::new();

    for (kind, service_id, destination) in uses {
        if kind == flow_kind::AI_PROVIDER {
            if let Some(dest) = destination.filter(|s| !s.is_empty()) {
                ai_providers.push(RecordAiProvider {
                    provider: dest,
                    via: None,
                });
            }
            continue;
        }
        if let Some(sid) = service_id {
            service_names.entry(sid).or_insert_with(|| {
                service_ids.push(sid);
                destination.unwrap_or_default()
            });
        }
    }

    let using: Vec<Uuid> = service_ids.into_iter().take(MAX_RECORD_SERVICES).collect();
    if using.is_empty() {
        return Ok(StoreFlowsRead {
            services: Vec::new(),
            external_hosts: Vec::new(),
            ai_providers: ai_providers
                .into_iter()
                .take(MAX_RECORD_AI_PROVIDERS)
                .collect(),
        });
    }

    let svc_rows: Vec<(Uuid, Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "name", "description"
           FROM "Service"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&using)
    .fetch_all(pool)
    .await?;
    let mut svc_by_id: HashMap<Uuid, (String, Option<String>)> = HashMap::new();
    for (id, name, desc) in svc_rows {
        svc_by_id.insert(id, (name.unwrap_or_default(), desc));
    }

    let sent: Vec<(String, Option<Uuid>, Option<String>)> = sqlx::query_as(
        r#"SELECT "kind", "serviceId", "destination"
           FROM "DataSecurityFlow"
           WHERE "projectId" = $1
             AND "serviceId" = ANY($2)
             AND "kind" = ANY($3)
             AND "deletedAt" IS NULL
           ORDER BY "callCount" DESC NULLS LAST
           LIMIT $4"#,
    )
    .bind(project_id)
    .bind(&using)
    .bind([flow_kind::EXTERNAL_HOST, flow_kind::AI_PROVIDER])
    .bind(MAX_FLOWS)
    .fetch_all(pool)
    .await?;

    let name_of = |sid: Option<Uuid>| -> String {
        let Some(sid) = sid else {
            return String::new();
        };
        if let Some((name, _)) = svc_by_id.get(&sid) {
            if !name.is_empty() {
                return name.clone();
            }
        }
        service_names.get(&sid).cloned().unwrap_or_default()
    };

    let mut external_hosts: Vec<RecordHost> = Vec::new();
    for (kind, sid, destination) in sent {
        let Some(dest) = destination.filter(|s| !s.is_empty()) else {
            continue;
        };
        let via = name_of(sid);
        if kind == flow_kind::EXTERNAL_HOST {
            if external_hosts.len() < MAX_RECORD_HOSTS {
                external_hosts.push(RecordHost { host: dest, via });
            }
        } else if ai_providers.len() < MAX_RECORD_AI_PROVIDERS {
            ai_providers.push(RecordAiProvider {
                provider: dest,
                via: (!via.is_empty()).then_some(via),
            });
        }
    }

    let mut seen_services: HashSet<Uuid> = HashSet::new();
    let mut services: Vec<RecordService> = Vec::new();
    for sid in using {
        if !seen_services.insert(sid) {
            continue;
        }
        let name = name_of(Some(sid));
        let description = svc_by_id.get(&sid).and_then(|(_, desc)| desc.clone());
        services.push(RecordService {
            service_id: sid.to_string(),
            name,
            description,
        });
    }

    Ok(StoreFlowsRead {
        services,
        external_hosts,
        ai_providers,
    })
}

/// `RecordOfProcessingDossier.read`: reads all non-failing facts for a store's record of
/// processing. The code that declares the store is looked for with `code_tasks`, as for an issue.
pub async fn read_record_dossier(
    pool: &PgPool,
    code_tasks: Option<&CodeTaskApiState>,
    project_id: Uuid,
    store: &PaperworkStore,
) -> RecordDossier {
    let flows = match read_store_flows(pool, project_id, store.id).await {
        Ok(flows) => flows,
        Err(error) => {
            tracing::error!(
                "DataSecurity AI: could not read where its data flows for a store's paperwork: {error}"
            );
            StoreFlowsRead::default()
        }
    };
    let copies: Vec<RecordCopyDossier> = match read_copies(pool, project_id, store.id).await {
        Ok(copies) => copies
            .into_iter()
            .map(|copy| RecordCopyDossier {
                other_store_id: copy.other_store.id.clone(),
                other_store: copy.other_store,
                is_copy_of_this_store: copy.is_copy_of_this_store,
            })
            .collect(),
        Err(error) => {
            tracing::error!(
                "DataSecurity AI: could not read copies of its data for a store's paperwork: {error}"
            );
            Vec::new()
        }
    };
    let telemetry_retention = {
        let store_ref = TelemetryStoreRef {
            id: store.id.to_string(),
            kind: store.record.kind.clone(),
            service_id: store.service_id.map(|id| id.to_string()),
            store_key: store.store_key.clone(),
        };
        match read_for_stores(pool, project_id, &[store_ref]).await {
            Ok(mut map) => map.remove(&store.id.to_string().to_lowercase()),
            Err(error) => {
                tracing::error!(
                    "DataSecurity AI: could not read how long OneUptime keeps it for a store's paperwork: {error}"
                );
                None
            }
        }
    };

    // An issue without a check: the store's own code, whatever its issues are about.
    let issue = IssueRecord::default();
    let declared_code = read_declared_code(code_tasks, project_id, &issue, &store.record).await;

    RecordDossier {
        store: store.record.clone(),
        store_description: store.description.clone(),
        subject_countries: store.subject_countries.clone(),
        services: flows.services,
        external_hosts: flows.external_hosts,
        ai_providers: flows.ai_providers,
        copies,
        telemetry_retention,
        declared_code,
    }
}

async fn read_assessment_issues(
    pool: &PgPool,
    project_id: Uuid,
    store_id: Uuid,
    status: &str,
    resolved_since: Option<DateTime<Utc>>,
    limit: usize,
) -> Result<Vec<AssessmentIssueRecord>, sqlx::Error> {
    let rows = if let Some(since) = resolved_since {
        sqlx::query(
            r#"SELECT "_id", "title", "checkId", "severity", "resolvedAt"
               FROM "DataSecurityIssue"
               WHERE "projectId" = $1 AND "dataStoreId" = $2 AND "status" = $3
                 AND "resolvedAt" >= $4 AND "deletedAt" IS NULL
               ORDER BY "resolvedAt" DESC NULLS LAST
               LIMIT $5"#,
        )
        .bind(project_id)
        .bind(store_id)
        .bind(status)
        .bind(since)
        .bind(i64::try_from(limit).unwrap_or(15))
        .fetch_all(pool)
        .await?
    } else {
        sqlx::query(
            r#"SELECT "_id", "title", "checkId", "severity", "resolvedAt"
               FROM "DataSecurityIssue"
               WHERE "projectId" = $1 AND "dataStoreId" = $2 AND "status" = $3
                 AND "deletedAt" IS NULL
               ORDER BY "riskScore" DESC NULLS LAST
               LIMIT $4"#,
        )
        .bind(project_id)
        .bind(store_id)
        .bind(status)
        .bind(i64::try_from(limit).unwrap_or(15))
        .fetch_all(pool)
        .await?
    };
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let id: Uuid = row.try_get("_id")?;
        out.push(AssessmentIssueRecord {
            id: id.to_string(),
            title: row
                .try_get::<Option<String>, _>("title")?
                .unwrap_or_default(),
            check_id: row
                .try_get::<Option<String>, _>("checkId")?
                .unwrap_or_default(),
            severity: row
                .try_get::<Option<String>, _>("severity")?
                .unwrap_or_default(),
            resolved_at: row.try_get("resolvedAt")?,
        });
    }
    Ok(out)
}

/// `RecordOfProcessingDossier.readForAssessment`.
pub async fn read_impact_assessment_dossier(
    pool: &PgPool,
    code_tasks: Option<&CodeTaskApiState>,
    project_id: Uuid,
    store: &PaperworkStore,
    record: Vec<RecordEntry>,
    now: DateTime<Utc>,
) -> ImpactAssessmentDossier {
    let record_dossier = read_record_dossier(pool, code_tasks, project_id, store).await;
    let access = match read_access(pool, project_id, store.id).await {
        Ok(access) => access,
        Err(error) => {
            tracing::error!(
                "DataSecurity AI: could not read who can reach the store for a store's paperwork: {error}"
            );
            Vec::new()
        }
    };
    let open_issues = match read_assessment_issues(
        pool,
        project_id,
        store.id,
        "Open",
        None,
        MAX_ASSESSMENT_OPEN_ISSUES,
    )
    .await
    {
        Ok(issues) => issues,
        Err(error) => {
            tracing::error!(
                "DataSecurity AI: could not read its open issues for a store's paperwork: {error}"
            );
            Vec::new()
        }
    };
    let fixed_since = now - Duration::days(FIXED_ISSUES_WINDOW_IN_DAYS);
    let fixed_issues = match read_assessment_issues(
        pool,
        project_id,
        store.id,
        "Resolved",
        Some(fixed_since),
        MAX_ASSESSMENT_FIXED_ISSUES,
    )
    .await
    {
        Ok(issues) => issues,
        Err(error) => {
            tracing::error!(
                "DataSecurity AI: could not read the issues fixed lately for a store's paperwork: {error}"
            );
            Vec::new()
        }
    };

    ImpactAssessmentDossier {
        record_dossier,
        access,
        open_issues,
        fixed_issues,
        record,
        now,
    }
}
