//! What OneUptime knows about a Data Security issue, read for its analysis (Node's
//! `Server/Utils/AI/DataSecurity/DataSecurityIssueDossier.ts` and `DataSecurityAiReads.readPlaces`
//! at `9d77202ce4e`).
//!
//! Deterministic first: the analysis is written from what Data Security's own records say, read
//! here as OneUptime - the issue, its store's configuration and what it holds, every grant on it
//! with when it was last used and the services the service map shows using it, copies of its data
//! in other stores, the security cases its issues opened, the response actions that fix the
//! issue's check and whether the store's connection allows them, what OneUptime AI proposed for
//! it, and its owners. Each read selects the columns the input may send and nothing more.
//!
//! A read that fails leaves its facts out rather than failing the analysis: the analysis says what
//! OneUptime could see. The code that declares a cloud store is looked for in the project's
//! connected repositories ([`read_declared_code`]) within [`DECLARED_CODE_TIMEOUT_IN_MS`].

use super::input::{
    AccessRecord, CopyRecord, DeclaredCodeRecord, Dossier, FindingRecord, IssueRecord, OtherStore,
    OwnersRecord, ProposalRecord, ResponseRecord, StoreRecord, MAX_ANALYSIS_CASES,
    MAX_ANALYSIS_CODE_PATHS, MAX_ANALYSIS_COPIES, MAX_ANALYSIS_OWNER_NAMES, MAX_ANALYSIS_PROPOSALS,
    MAX_ISSUE_FINDINGS_FOR_AI,
};
use crate::data_security::checks::{
    is_telemetry_finding_check, telemetry_check_of_data_type, CheckedFinding,
    FINDING_FRESHNESS_IN_DAYS,
};
use crate::data_security::grouping::Tags;
use crate::data_security::resolution::RESPONSE_ACTIONS;
use chrono::{DateTime, Duration, Utc};
use ou_ai::code_task::CodeTaskApiState;
use ou_code_host::declared_code::{
    best as get_best, managed_as_code, read_declared_code as parse_declared_code,
    repository_full_name, DeclaredCodeKind, DeclaredResource,
};
use ou_db_pg::PgService;
use ou_model_hooks::feed::{member_name, pending_invitee_name, FEED_INVITEE_UNNAMED};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::future::Future;
use uuid::Uuid;

/// The flows that are copies of a store's data (`COPY_FLOW_KIND`).
const COPY_FLOW_KIND: &str = "Copy";
/// The longest OneUptime waits for the code that declares a store to be found
/// (`DECLARED_CODE_TIMEOUT_IN_MS`).
pub const DECLARED_CODE_TIMEOUT_IN_MS: u64 = 20 * 1000;
/// The most access entries of a store read for one analysis (`MAX_DOSSIER_ACCESS_ENTRIES`).
const MAX_DOSSIER_ACCESS_ENTRIES: i64 = 200;
/// The most issues of the store read for the security cases they opened.
const MAX_CASE_ISSUES: i64 = 50;
/// The most findings looked through for a telemetry issue's places (`PLACES_READ`).
const PLACES_READ: i64 = 100;
/// `FEED_NOBODY_NAMED`.
const NOBODY_NAMED: &str = "Somebody";

/// The issue is not one of the project's, or has no store.
pub const ISSUE_NOT_FOUND: &str = "Issue not found.";
/// Its store is gone.
pub const STORE_NOT_FOUND: &str = "Data store not found.";

/// `orNothing`: a read that fails leaves its facts out - logged, never thrown.
async fn or_nothing<T, F>(what: &str, read: F, nothing: T) -> T
where
    F: Future<Output = Result<T, sqlx::Error>>,
{
    match read.await {
        Ok(value) => value,
        Err(error) => {
            tracing::error!(
                "DataSecurity AI: could not read {what} for an issue's analysis: {error}"
            );
            nothing
        }
    }
}

/// Whether a JavaScript object iterates `key` among its integer keys, first and in order.
fn array_index(key: &str) -> Option<u32> {
    let index: u32 = key.parse().ok()?;
    (index < u32::MAX && index.to_string() == key).then_some(index)
}

/// A JSON object's entries in the order Node reads them from PostgreSQL: a `jsonb` keeps its
/// keys shortest first, then by their bytes, and a JavaScript object puts its integer keys first.
pub fn jsonb_entries(map: &Map<String, Value>) -> Vec<(String, Value)> {
    let mut entries: Vec<(String, Value)> = map
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    entries.sort_by(|(a, _), (b, _)| match (array_index(a), array_index(b)) {
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.len().cmp(&b.len()).then(a.as_bytes().cmp(b.as_bytes())),
    });
    entries
}

fn texts(value: Option<Value>) -> Vec<String> {
    value
        .and_then(|value| value.as_array().cloned())
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// The issue as the analysis reads it, with its project's store.
async fn read_issue(
    pool: &PgPool,
    project_id: Uuid,
    issue_id: Uuid,
) -> Result<Option<IssueRecord>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "_id", "title", "checkId", "checkGroup", "severity", "evidence", "dataTypeIds",
                  "dataStoreId", "securityCaseId"
           FROM "DataSecurityIssue"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(issue_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let id: Uuid = row.try_get("_id")?;
    let store: Uuid = row.try_get("dataStoreId")?;
    let case: Option<Uuid> = row.try_get("securityCaseId")?;
    Ok(Some(IssueRecord {
        id: id.to_string(),
        title: row.try_get("title")?,
        check_id: row.try_get("checkId")?,
        check_group: row.try_get("checkGroup")?,
        severity: row.try_get("severity")?,
        evidence: row.try_get("evidence")?,
        data_type_ids: texts(row.try_get("dataTypeIds")?),
        data_store_id: store.to_string(),
        security_case_id: case.map(|case| case.to_string()),
    }))
}

/// A store as the analysis reads it.
pub async fn read_store(
    pool: &PgPool,
    project_id: Uuid,
    store_id: Uuid,
) -> Result<Option<StoreRecord>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "_id", "name", "kind", "provider", "region", "environment", "sensitivity",
                  "sensitivityOverride", "providerResourceId", "dataTypeIds", "dataCategories",
                  "exposure", "isPublicByDesign", "cloudTags", "posture", "estimatedRecords",
                  "objectCount"
           FROM "DataStore"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(store_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let id: Uuid = row.try_get("_id")?;
    let tags: Option<Value> = row.try_get("cloudTags")?;
    let records: Option<i64> = row.try_get("estimatedRecords")?;
    let objects: Option<i64> = row.try_get("objectCount")?;
    #[allow(clippy::cast_precision_loss)]
    let number = |value: Option<i64>| value.map(|value| value as f64);
    Ok(Some(StoreRecord {
        id: id.to_string(),
        name: row.try_get("name")?,
        kind: row.try_get("kind")?,
        provider: row.try_get("provider")?,
        region: row.try_get("region")?,
        environment: row.try_get("environment")?,
        sensitivity: row.try_get("sensitivity")?,
        sensitivity_override: row.try_get("sensitivityOverride")?,
        provider_resource_id: row.try_get("providerResourceId")?,
        data_type_ids: texts(row.try_get("dataTypeIds")?),
        data_categories: texts(row.try_get("dataCategories")?),
        exposure: row.try_get("exposure")?,
        is_public_by_design: row.try_get("isPublicByDesign")?,
        cloud_tags: tags
            .as_ref()
            .and_then(Value::as_object)
            .map(jsonb_entries)
            .unwrap_or_default(),
        posture: row.try_get("posture")?,
        estimated_records: number(records),
        object_count: number(objects),
    }))
}

/// `readPlaces`: where a telemetry issue's data sits - the findings its check counts, each data
/// type and its location, the most matched first. None for any other issue.
async fn read_places(
    pool: &PgPool,
    project_id: Uuid,
    issue: &IssueRecord,
    now: DateTime<Utc>,
) -> Result<Vec<FindingRecord>, sqlx::Error> {
    if !is_telemetry_finding_check(&issue.check_id) {
        return Ok(Vec::new());
    }
    let Ok(store_id) = Uuid::parse_str(&issue.data_store_id) else {
        return Ok(Vec::new());
    };
    let rows = sqlx::query(
        r#"SELECT "_id", "dataTypeId", "dataTypeName", "location", "locationKind", "confidence",
                  "matchCount", "isConfirmed", "isAiSuggested", "isScrubbed"
           FROM "DataStoreFinding"
           WHERE "projectId" = $1 AND "dataStoreId" = $2 AND "isSuppressed" = false
             AND "isScrubbed" = false AND "lastSeenAt" >= $3 AND "deletedAt" IS NULL
           ORDER BY "matchCount" DESC, "_id" ASC LIMIT $4"#,
    )
    .bind(project_id)
    .bind(store_id)
    .bind(now - Duration::days(FINDING_FRESHNESS_IN_DAYS))
    .bind(PLACES_READ)
    .fetch_all(pool)
    .await?;
    let mut places = Vec::new();
    for row in rows {
        let data_type_id: String = row.try_get("dataTypeId")?;
        let confidence: Option<String> = row.try_get("confidence")?;
        let match_count: i32 = row.try_get("matchCount")?;
        // What `isUnscrubbedTelemetryFinding` reads of a place: never whether a fix stopped it.
        let counted = CheckedFinding {
            confidence: confidence.as_deref(),
            match_count: i64::from(match_count),
            is_confirmed: row.try_get("isConfirmed")?,
            is_ai_suggested: row.try_get("isAiSuggested")?,
            is_scrubbed: row.try_get("isScrubbed")?,
            is_fixed: false,
        };
        if !counted.is_unscrubbed_telemetry()
            || telemetry_check_of_data_type(&data_type_id) != issue.check_id
        {
            continue;
        }
        let id: Uuid = row.try_get("_id")?;
        places.push(FindingRecord {
            id: id.to_string(),
            data_type_id: Some(data_type_id),
            data_type_name: row.try_get("dataTypeName")?,
            location: row.try_get("location")?,
            location_kind: row.try_get("locationKind")?,
        });
        if places.len() >= MAX_ISSUE_FINDINGS_FOR_AI {
            break;
        }
    }
    Ok(places)
}

/// `readAccess`: every grant on the store, the services seen in traces among them.
pub(crate) async fn read_access(
    pool: &PgPool,
    project_id: Uuid,
    store_id: Uuid,
) -> Result<Vec<AccessRecord>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "principal", "principalName", "principalType", "accessLevel",
                  "grantedVia", "isExternal", "isPublic", "isSeenInTraces", "isUnused", "lastUsedAt"
           FROM "DataStoreAccess"
           WHERE "projectId" = $1 AND "dataStoreId" = $2 AND "deletedAt" IS NULL
           ORDER BY "lastUsedAt" DESC, "_id" ASC LIMIT $3"#,
    )
    .bind(project_id)
    .bind(store_id)
    .bind(MAX_DOSSIER_ACCESS_ENTRIES)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            let id: Uuid = row.try_get("_id")?;
            Ok(AccessRecord {
                id: id.to_string(),
                principal: row.try_get("principal")?,
                principal_name: row.try_get("principalName")?,
                principal_type: row.try_get("principalType")?,
                access_level: row.try_get("accessLevel")?,
                granted_via: row.try_get("grantedVia")?,
                is_external: row.try_get("isExternal")?,
                is_public: row.try_get("isPublic")?,
                is_seen_in_traces: row.try_get("isSeenInTraces")?,
                is_unused: row.try_get("isUnused")?,
                last_used_at: row.try_get("lastUsedAt")?,
            })
        })
        .collect()
}

/// `readCopies`: copies of the store's data, either way, with the other store's name.
pub(crate) async fn read_copies(
    pool: &PgPool,
    project_id: Uuid,
    store_id: Uuid,
) -> Result<Vec<CopyRecord>, sqlx::Error> {
    let flows = |column: &'static str| {
        let sql = format!(
            r#"SELECT "_id", "sourceDataStoreId", "destinationDataStoreId", "overlapPercent"
               FROM "DataSecurityFlow"
               WHERE "projectId" = $1 AND "kind" = $2 AND "{column}" = $3 AND "deletedAt" IS NULL
               ORDER BY "overlapPercent" DESC, "_id" ASC LIMIT $4"#
        );
        async move {
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(project_id)
                .bind(COPY_FLOW_KIND)
                .bind(store_id)
                .bind(i64::try_from(MAX_ANALYSIS_COPIES).unwrap_or(i64::MAX))
                .fetch_all(pool)
                .await
        }
    };
    let outward = flows("sourceDataStoreId").await?;
    let inward = flows("destinationDataStoreId").await?;
    // Each copy: its flow, the other store, and whether the other holds this one's data.
    let mut copies: Vec<(Uuid, Uuid, bool, i32)> = Vec::new();
    for (rows, other_column, is_copy_of_this_store) in [
        (&outward, "destinationDataStoreId", true),
        (&inward, "sourceDataStoreId", false),
    ] {
        for row in rows {
            let flow: Uuid = row.try_get("_id")?;
            let other: Option<Uuid> = row.try_get(other_column)?;
            let overlap: i32 = row.try_get("overlapPercent")?;
            if let Some(other) = other {
                copies.push((flow, other, is_copy_of_this_store, overlap));
            }
        }
    }
    if copies.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<Uuid> = copies.iter().map(|copy| copy.1).collect();
    let others = sqlx::query(
        r#"SELECT "_id", "name", "kind", "region", "environment" FROM "DataStore"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&ids)
    .bind(i64::try_from(MAX_ANALYSIS_COPIES * 2).unwrap_or(i64::MAX))
    .fetch_all(pool)
    .await?;
    let mut by_id: Vec<OtherStore> = Vec::new();
    for row in others {
        let id: Uuid = row.try_get("_id")?;
        by_id.push(OtherStore {
            id: id.to_string(),
            name: row.try_get("name")?,
            kind: row.try_get("kind")?,
            region: row.try_get("region")?,
            environment: row.try_get("environment")?,
        });
    }
    let mut found: Vec<(i32, CopyRecord)> = copies
        .into_iter()
        .filter_map(|(flow, other, is_copy_of_this_store, overlap)| {
            let other = other.to_string();
            let store = by_id.iter().find(|store| store.id == other)?;
            Some((
                overlap,
                CopyRecord {
                    flow_id: flow.to_string(),
                    other_store: store.clone(),
                    is_copy_of_this_store,
                    overlap_percent: Some(f64::from(overlap)),
                },
            ))
        })
        .collect();
    found.sort_by_key(|(overlap, _)| std::cmp::Reverse(*overlap));
    Ok(found
        .into_iter()
        .take(MAX_ANALYSIS_COPIES)
        .map(|(_, copy)| copy)
        .collect())
}

/// `readSecurityCaseIds`: the case the issue opened or joined, and the ones the store's other
/// issues did - Data Security opens one case per store.
async fn read_security_case_ids(
    pool: &PgPool,
    project_id: Uuid,
    issue: &IssueRecord,
) -> Result<Vec<String>, sqlx::Error> {
    let mut ids: Vec<String> = Vec::new();
    if let Some(case) = issue.security_case_id.as_ref() {
        ids.push(case.clone());
    }
    let Ok(store_id) = Uuid::parse_str(&issue.data_store_id) else {
        return Ok(ids);
    };
    let others: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "securityCaseId" FROM "DataSecurityIssue"
           WHERE "projectId" = $1 AND "dataStoreId" = $2 AND "securityCaseId" IS NOT NULL
             AND "deletedAt" IS NULL
           ORDER BY "riskScore" DESC, "_id" ASC LIMIT $3"#,
    )
    .bind(project_id)
    .bind(store_id)
    .bind(MAX_CASE_ISSUES)
    .fetch_all(pool)
    .await?;
    for case in others {
        let case = case.to_string();
        if !ids.contains(&case) {
            ids.push(case);
        }
    }
    ids.truncate(MAX_ANALYSIS_CASES);
    Ok(ids)
}

/// `DATA_SECURITY_RESPONSE_ACTION_KINDS` and `DATA_SECURITY_RESPONSE_ACTION_CHECKS`: the kinds of
/// store each response action can change, and the checks it fixes.
pub(crate) fn response_action_reach(
    action: &str,
) -> (&'static [&'static str], &'static [&'static str]) {
    use crate::data_security::kinds::kind as k;
    match action {
        "Block public access" => (
            &[
                k::AWS_S3_BUCKET,
                k::AZURE_STORAGE_ACCOUNT,
                k::GCP_STORAGE_BUCKET,
            ],
            &["public-read", "public-write", "public-access-not-blocked"],
        ),
        "Revoke sharing" => (
            &[
                k::AWS_RDS_SNAPSHOT,
                k::AWS_RDS_INSTANCE,
                k::AWS_RDS_CLUSTER,
                k::AWS_DOCUMENTDB_CLUSTER,
            ],
            &["snapshot-public", "snapshot-shared-externally"],
        ),
        "Turn on versioning" => (
            &[k::AWS_S3_BUCKET, k::GCP_STORAGE_BUCKET],
            &["deleted-data-not-recoverable"],
        ),
        "Turn on soft delete" => (
            &[k::AZURE_STORAGE_ACCOUNT],
            &["deleted-data-not-recoverable"],
        ),
        "Turn off object ACLs" => (&[k::AWS_S3_BUCKET], &["object-acls-enabled"]),
        "Turn on uniform access" => (&[k::GCP_STORAGE_BUCKET], &["object-acls-enabled"]),
        "Require secure transfer" => (
            &[k::AZURE_STORAGE_ACCOUNT],
            &["encryption-in-transit-not-enforced", "weak-tls"],
        ),
        "Turn on point-in-time recovery" => {
            (&[k::AWS_DYNAMODB_TABLE], &["no-point-in-time-recovery"])
        }
        _ => (&[], &[]),
    }
}

/// `readResponses` (`DataSecurityResponse.getAvailability`): the response actions that fix the
/// issue's check on its store, and whether each can run now - through the store's cloud
/// connection, with its "Data security response" setting on.
async fn read_responses(
    pool: &PgPool,
    project_id: Uuid,
    issue: &IssueRecord,
    store_id: Uuid,
) -> Result<Vec<ResponseRecord>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "kind", "cloudConnectionId", "isPublicByDesign" FROM "DataStore"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(store_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(Vec::new());
    };
    let kind: String = row.try_get("kind")?;
    let connection_id: Option<Uuid> = row.try_get("cloudConnectionId")?;
    let is_public_by_design: bool = row.try_get("isPublicByDesign")?;
    let actions: Vec<&str> = RESPONSE_ACTIONS
        .iter()
        .copied()
        .filter(|action| response_action_reach(action).0.contains(&kind.as_str()))
        .collect();
    if actions.is_empty() {
        return Ok(Vec::new());
    }
    let connection_reason = match connection_id {
        None => Some("NotThroughACloud"),
        Some(connection_id) => {
            let connection = sqlx::query(
                r#"SELECT "config", "isEnabled" FROM "CloudConnection"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(connection_id)
            .bind(project_id)
            .fetch_optional(pool)
            .await?;
            match connection {
                None => Some("ConnectionGone"),
                Some(connection) => {
                    let is_enabled: bool = connection.try_get("isEnabled")?;
                    let config: Option<Value> = connection.try_get("config")?;
                    let is_response_on = config
                        .as_ref()
                        .and_then(|config| config.get("dataSecurityResponse"))
                        .and_then(Value::as_str)
                        == Some("block");
                    if !is_enabled {
                        Some("ConnectionGone")
                    } else if !is_response_on {
                        Some("ResponseOff")
                    } else {
                        None
                    }
                }
            }
        }
    };
    Ok(actions
        .into_iter()
        .filter(|action| {
            response_action_reach(action)
                .1
                .contains(&issue.check_id.as_str())
        })
        .map(|action| {
            let reason = if action == "Block public access" && is_public_by_design {
                Some("PublicByDesign")
            } else {
                connection_reason
            };
            ResponseRecord {
                action: action.to_string(),
                is_available: reason.is_none(),
                unavailable_reason: reason.map(str::to_string),
            }
        })
        .collect())
}

/// `readProposals`: what OneUptime AI proposed for the issue, the newest first.
async fn read_proposals(
    pool: &PgPool,
    project_id: Uuid,
    issue_id: Uuid,
) -> Result<Vec<ProposalRecord>, sqlx::Error> {
    let rows: Vec<(Uuid, String, String)> = sqlx::query_as(
        r#"SELECT "_id", "kind", "status" FROM "DataSecurityAiProposal"
           WHERE "projectId" = $1 AND "dataSecurityIssueId" = $2 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC, "_id" ASC LIMIT $3"#,
    )
    .bind(project_id)
    .bind(issue_id)
    .bind(i64::try_from(MAX_ANALYSIS_PROPOSALS).unwrap_or(i64::MAX))
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .filter(|(_, kind, status)| !kind.is_empty() && !status.is_empty())
        .map(|(id, kind, status)| ProposalRecord {
            proposal_id: id.to_string(),
            kind,
            status,
        })
        .collect())
}

/// `FeedPersonName.readNames` of one owner: someone only invited by the name typed with their
/// invitation, a member by their name - never their address - and "Somebody" when it cannot be
/// read.
async fn owner_name(
    service: &PgService,
    project_id: Uuid,
    user_id: Uuid,
    name: Option<&str>,
) -> String {
    match pending_invitee_name(service, &user_id.to_string(), &project_id.to_string()).await {
        Ok(Some(invited)) => {
            let name = ou_model_hooks::feed::display_name(invited.as_deref());
            if name.is_empty() {
                FEED_INVITEE_UNNAMED.to_string()
            } else {
                name
            }
        }
        Ok(None) => {
            let name = member_name(name, None);
            if name.is_empty() {
                NOBODY_NAMED.to_string()
            } else {
                name
            }
        }
        Err(error) => {
            tracing::error!(
                "DataSecurity AI: could not read whether an owner of a store is only invited to project {project_id}: {error}"
            );
            NOBODY_NAMED.to_string()
        }
    }
}

/// `readOwners`: the store's owners - the people and teams, by name for the card, and the rows
/// they were read from. A person's email is never read.
async fn read_owners(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    store_id: Uuid,
) -> Result<OwnersRecord, sqlx::Error> {
    let limit = i64::try_from(MAX_ANALYSIS_OWNER_NAMES * 4).unwrap_or(i64::MAX);
    let users: Vec<(Uuid, Uuid, Option<String>)> = sqlx::query_as(
        r#"SELECT owner."_id", owner."userId", u."name"
           FROM "DataStoreOwnerUser" owner
           LEFT JOIN "User" u ON u."_id" = owner."userId"
           WHERE owner."projectId" = $1 AND owner."dataStoreId" = $2 AND owner."deletedAt" IS NULL
           ORDER BY owner."_id" ASC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(store_id)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    let teams: Vec<(Uuid, Option<String>)> = sqlx::query_as(
        r#"SELECT owner."_id", team."name"
           FROM "DataStoreOwnerTeam" owner
           LEFT JOIN "Team" team ON team."_id" = owner."teamId"
           WHERE owner."projectId" = $1 AND owner."dataStoreId" = $2 AND owner."deletedAt" IS NULL
           ORDER BY owner."_id" ASC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(store_id)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    let mut names: Vec<String> = Vec::new();
    for (_, user_id, name) in &users {
        let name = owner_name(service, project_id, *user_id, name.as_deref()).await;
        if name != NOBODY_NAMED && !names.contains(&name) {
            names.push(name);
        }
    }
    for (_, name) in &teams {
        let name = ou_database_agent::js::js_trim(name.as_deref().unwrap_or_default()).to_string();
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
    names.truncate(MAX_ANALYSIS_OWNER_NAMES);
    Ok(OwnersRecord {
        record_ids: users
            .iter()
            .map(|(id, _, _)| id.to_string())
            .chain(teams.iter().map(|(id, _)| id.to_string()))
            .collect(),
        names,
        count: users.len() + teams.len(),
    })
}

/// Display name of a declared code kind (`DECLARED_CODE_KIND_NAMES`).
pub fn declared_code_kind_name(kind: DeclaredCodeKind) -> &'static str {
    match kind {
        DeclaredCodeKind::Terraform => "Terraform",
        DeclaredCodeKind::CloudFormation => "CloudFormation",
        DeclaredCodeKind::Bicep => "Bicep",
        DeclaredCodeKind::Pulumi => "Pulumi",
        DeclaredCodeKind::Crossplane => "Crossplane",
        DeclaredCodeKind::GitOps => "GitOps",
    }
}

/// `readDeclaredCode`: the repository and files that declare a cloud store, looked for in the
/// project's connected Code repositories within [`DECLARED_CODE_TIMEOUT_IN_MS`]. Returns `None`
/// for telemetry checks, stores without IaC tags, when Code is unavailable, on timeout, or on
/// error.
pub async fn read_declared_code(
    code_tasks: Option<&CodeTaskApiState>,
    project_id: Uuid,
    issue: &IssueRecord,
    store: &StoreRecord,
) -> Option<DeclaredCodeRecord> {
    if is_telemetry_finding_check(&issue.check_id) {
        return None;
    }
    let code_tasks = code_tasks?;
    let mut tags_map = Tags::new();
    let mut json_tags = Map::new();
    for (k, v) in &store.cloud_tags {
        if let Some(s) = v.as_str() {
            let trimmed = ou_database_agent::js::js_trim(s);
            if !trimmed.is_empty() {
                tags_map.insert(k.clone(), trimmed.to_string());
                json_tags.insert(k.clone(), Value::String(trimmed.to_string()));
            }
        }
    }
    let declared = parse_declared_code(managed_as_code(&tags_map).as_deref())?;
    let resource = DeclaredResource {
        name: store.name.as_deref().unwrap_or_default(),
        tags: &json_tags,
        additional_names: &[],
    };
    let candidates = match tokio::time::timeout(
        std::time::Duration::from_millis(DECLARED_CODE_TIMEOUT_IN_MS),
        code_tasks.declared_code_candidates(project_id, &declared, resource),
    )
    .await
    {
        Ok(Ok(candidates)) => candidates,
        Ok(Err(error)) => {
            tracing::error!(
                "DataSecurity AI: could not read the code that declares the store for an issue's analysis: {error}"
            );
            return None;
        }
        Err(_) => return None,
    };
    let best = get_best(&candidates)?;
    Some(DeclaredCodeRecord {
        repository_id: best.repository.id.clone(),
        repository_name: repository_full_name(
            &best.repository.name,
            &best.repository.organization_name,
            &best.repository.repository_name,
        ),
        paths: best
            .matched_paths
            .iter()
            .take(MAX_ANALYSIS_CODE_PATHS)
            .cloned()
            .collect(),
        code_kind: declared_code_kind_name(declared.kind).to_string(),
        reason: best.reason.as_str().to_string(),
    })
}

/// `DataSecurityIssueDossier.read`: everything the analysis of an issue is written from, read as
/// OneUptime with the project scoped. An issue of another project, or with no store, is not
/// found.
#[cfg(any(test, feature = "testkit"))]
pub async fn read_dossier(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    issue_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Dossier, String> {
    read_dossier_with_code_tasks(service, pool, None, project_id, issue_id, now).await
}

/// Like [`read_dossier`], also reading the repository and files that declare the store through
/// `code_tasks` when available.
pub async fn read_dossier_with_code_tasks(
    service: &PgService,
    pool: &PgPool,
    code_tasks: Option<&CodeTaskApiState>,
    project_id: Uuid,
    issue_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Dossier, String> {
    let issue = read_issue(pool, project_id, issue_id)
        .await
        .map_err(|error| error.to_string())?
        .ok_or(ISSUE_NOT_FOUND)?;
    let store_id = Uuid::parse_str(&issue.data_store_id).map_err(|_| ISSUE_NOT_FOUND)?;
    let store = read_store(pool, project_id, store_id)
        .await
        .map_err(|error| error.to_string())?
        .ok_or(STORE_NOT_FOUND)?;
    let places = or_nothing(
        "where its data sits",
        read_places(pool, project_id, &issue, now),
        Vec::new(),
    )
    .await;
    let access = or_nothing(
        "who can reach the store",
        read_access(pool, project_id, store_id),
        Vec::new(),
    )
    .await;
    let copies = or_nothing(
        "copies of its data",
        read_copies(pool, project_id, store_id),
        Vec::new(),
    )
    .await;
    let security_case_ids = or_nothing(
        "its security cases",
        read_security_case_ids(pool, project_id, &issue),
        Vec::new(),
    )
    .await;
    let responses = or_nothing(
        "the response actions",
        read_responses(pool, project_id, &issue, store_id),
        Vec::new(),
    )
    .await;
    let proposals = or_nothing(
        "OneUptime AI's proposals",
        read_proposals(pool, project_id, issue_id),
        Vec::new(),
    )
    .await;
    let declared_code = read_declared_code(code_tasks, project_id, &issue, &store).await;
    let owners = or_nothing(
        "the store's owners",
        read_owners(service, pool, project_id, store_id),
        OwnersRecord::default(),
    )
    .await;
    Ok(Dossier {
        issue,
        store,
        places,
        access,
        copies,
        security_case_ids,
        responses,
        proposals,
        declared_code,
        owners,
        now,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_stores_tags_are_read_in_the_order_node_reads_them() {
        let tags =
            json!({ "team": "a", "Name": "b", "env": "c", "10": "d", "2": "e", "owner": "f" });
        let keys: Vec<String> = tags
            .as_object()
            .map(jsonb_entries)
            .unwrap_or_default()
            .into_iter()
            .map(|(key, _)| key)
            .collect();
        assert_eq!(keys, ["2", "10", "env", "Name", "team", "owner"]);
    }

    #[test]
    fn a_response_action_fixes_its_checks_on_the_stores_it_can_change() {
        let (kinds, checks) = response_action_reach("Block public access");
        assert!(kinds.contains(&"AWS S3 Bucket"));
        assert!(checks.contains(&"public-read"));
        assert_eq!(response_action_reach("Nothing"), (&[][..], &[][..]));
    }
}
