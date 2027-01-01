//! Which of a cloud account's changes OneUptime AI made, and for which fix (Node's
//! `CloudAiChangeAttribution.ts`).
//!
//! A change OneUptime AI makes in a cloud account is executed by the account's Cloud AI agent
//! under its own identity, so the cloud's activity log records it under that role or principal.
//! Here a change is attributed to OneUptime AI by:
//!
//! - **WHO**: the agent's own identity in its cloud — on AWS, an assumed-role session of its
//!   write or task role in this account (`userIdentity.arn`); on Azure, the managed identity
//!   object IDs reported in its posture; on Google Cloud, its service accounts in this project
//!   plus any reported in its posture.
//! - **WHEN and WHAT**: the agent's `AiRemediation` `ResourceCommand` `RunnerJob` running when
//!   the cloud stamped the change (with 2-minute clock slack either side; fixes and rollbacks,
//!   never dry runs or reads), disambiguated by target resource when multiple jobs ran at once.
//!
//! A change of the agent's that no job explains is still marked `oneuptime-ai`, without a fix.
//! Every database read fails soft so attribution never blocks recording cloud changes.

use super::changes::{ChangeKind, CloudChange, ResourceIndex, TouchedResource};
use super::oneuptime_aws_sessions::parse_assumed_role_arn;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_model_hooks::js;
use ou_resource_policy::cloud_catalog::{
    is_same_cloud_resource_id, parse_cloud_command, CloudProvider, CLOUD_PROGRAM,
};
use ou_resource_policy::types::{AiResourceType, ResourceCommandTier};
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// AWS Cloud AI agent default task role name (`AWS_CLOUD_AI_AGENT_TASK_ROLE_NAME`).
pub const AWS_CLOUD_AI_AGENT_TASK_ROLE_NAME: &str = "OneUptimeAiAgentTask";
/// AWS Cloud AI agent default write role name (`AWS_CLOUD_AI_AGENT_WRITE_ROLE_NAME`).
pub const AWS_CLOUD_AI_AGENT_WRITE_ROLE_NAME: &str = "OneUptimeAiAgentWrite";
/// GCP Cloud AI agent default service account id (`GCP_CLOUD_AI_AGENT_SERVICE_ACCOUNT_ID`).
pub const GCP_CLOUD_AI_AGENT_SERVICE_ACCOUNT_ID: &str = "oneuptime-ai-agent";
/// GCP Cloud AI agent default write service account id (`GCP_CLOUD_AI_AGENT_WRITE_SERVICE_ACCOUNT_ID`).
pub const GCP_CLOUD_AI_AGENT_WRITE_SERVICE_ACCOUNT_ID: &str = "oneuptime-ai-agent-write";

/// Step ID prefix for rollback remediation commands (`ROLLBACK_COMMAND_STEP_ID_PREFIX`).
pub const ROLLBACK_COMMAND_STEP_ID_PREFIX: &str = "ai-rollback-";
/// Step ID prefix for dry-run remediation commands (`DRY_RUN_COMMAND_STEP_ID_PREFIX`).
pub const DRY_RUN_COMMAND_STEP_ID_PREFIX: &str = "ai-dry-run-";

/// Clock slack allowed on either side of a job's execution window (`CLOUD_AI_CHANGE_CLOCK_SLACK_MS`).
pub const CLOUD_AI_CHANGE_CLOCK_SLACK_MS: i64 = 2 * 60 * 1000;
/// Look-back window before the earliest agent change when reading jobs (`CLOUD_AI_CHANGE_JOB_LOOK_BACK_MS`).
pub const CLOUD_AI_CHANGE_JOB_LOOK_BACK_MS: i64 = 2 * 60 * 60 * 1000;
/// Maximum runner jobs read for one account's batch (`CLOUD_AI_CHANGE_JOB_LIMIT`).
pub const CLOUD_AI_CHANGE_JOB_LIMIT: i64 = 200;

/// Maximum posture string length (`MAX_POSTURE_STRING_LENGTH`).
const MAX_POSTURE_STRING_LENGTH: usize = 256;
/// Maximum posture list / detail entries (`MAX_POSTURE_LIST_ENTRIES`).
const MAX_POSTURE_LIST_ENTRIES: usize = 64;

/// Statuses of a job that may have executed its call (`RAN_STATUSES`).
const RAN_STATUSES: [&str; 4] = ["Claimed", "Running", "Succeeded", "Failed"];

/// Whether the job behind a change OneUptime AI made was the fix itself or its rollback
/// (`CloudAiChangeStep`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudAiChangeStep {
    Fix,
    Rollback,
}

impl CloudAiChangeStep {
    /// Wire value stored in `oneuptime.ai.step`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fix => "fix",
            Self::Rollback => "rollback",
        }
    }
}

/// Who the account's Cloud AI agent is, as its cloud names it (`CloudAiAgentPrincipals`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudAiAgentPrincipals {
    pub provider: CloudProvider,
    /// The cloud's own account / subscription / project identifier.
    pub account_id: String,
    /// AWS: role names whose sessions are the agent's, lowercased.
    pub aws_role_names: Vec<String>,
    /// Azure: managed identity object IDs, lowercased.
    pub azure_principal_ids: Vec<String>,
    /// Google Cloud: service account emails, lowercased.
    pub gcp_service_accounts: Vec<String>,
}

/// One change job of the agent's, as a change is matched to it (`CloudAiChangeJob`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudAiChangeJob {
    pub job_id: Uuid,
    pub step: CloudAiChangeStep,
    /// When the job could have made its call: started, else claimed, else created.
    pub from: DateTime<Utc>,
    /// `None` while still running.
    pub to: Option<DateTime<Utc>>,
    /// The cloud resource ID named by the command.
    pub target_id: Option<String>,
    /// The `CloudResource._id` matched for `target_id`.
    pub target_row_id: Option<Uuid>,
    pub suggestion_id: Option<Uuid>,
    pub ai_run_id: Option<Uuid>,
    pub incident_id: Option<Uuid>,
    pub alert_id: Option<Uuid>,
}

/// A change made by the account's Cloud AI agent, with the job it belongs to when known
/// (`CloudAiChangeMatch`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudAiChangeMatch {
    pub job: Option<CloudAiChangeJob>,
}

/// One `RunnerJob` row as read from Postgres for change attribution.
#[derive(Debug, Clone)]
pub struct StoredRunnerJob {
    pub id: Uuid,
    pub step_id: String,
    pub payload: Option<Value>,
    pub status: String,
    pub ai_run_id: Option<Uuid>,
    pub auto_remediation_suggestion_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub claimed_at: Option<DateTime<Utc>>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
}

/// One `AutoRemediationSuggestion` row's incident/alert linkage. A private incident or alert is
/// none: everybody who reads the project's telemetry reads the change that would name it.
#[derive(Debug, Clone, Copy)]
pub struct StoredSuggestion {
    pub id: Uuid,
    pub incident_id: Option<Uuid>,
    pub alert_id: Option<Uuid>,
}

/// Attribution context for one cloud account's batch of changes (`CloudAiChangeAttribution`).
#[derive(Debug, Clone, Default)]
pub struct CloudAiChangeAttribution {
    principals: Option<CloudAiAgentPrincipals>,
    jobs: Vec<CloudAiChangeJob>,
    now: DateTime<Utc>,
}

impl CloudAiChangeAttribution {
    /// Attribution matching nothing (`NOTHING_ATTRIBUTED`).
    pub fn nothing() -> Self {
        Self::default()
    }

    /// Matches one change against this account's agent and jobs.
    pub fn match_change(
        &self,
        change: &CloudChange,
        resource_row_id: Option<Uuid>,
    ) -> Option<CloudAiChangeMatch> {
        let principals = self.principals.as_ref()?;
        if !is_cloud_ai_agent_change(change, principals) {
            return None;
        }
        Some(CloudAiChangeMatch {
            job: pick_cloud_ai_change_job(change, resource_row_id, &self.jobs, self.now),
        })
    }
}

/// Maps `"aws" | "azure" | "gcp"` to the catalog [`CloudProvider`].
pub fn cloud_provider_of(provider: &str) -> Option<CloudProvider> {
    match provider {
        "aws" => Some(CloudProvider::Aws),
        "azure" => Some(CloudProvider::Azure),
        "gcp" => Some(CloudProvider::Gcp),
        _ => None,
    }
}

fn ai_resource_type_of(provider: CloudProvider) -> AiResourceType {
    match provider {
        CloudProvider::Aws => AiResourceType::AwsAccount,
        CloudProvider::Azure => AiResourceType::AzureSubscription,
        CloudProvider::Gcp => AiResourceType::GoogleCloudProject,
    }
}

fn gcp_service_account_email(service_account_id: &str, project_id: &str) -> String {
    format!(
        "{service_account_id}@{}.iam.gserviceaccount.com",
        js::trim(project_id)
    )
}

/// Extracts the string `details` map from a stored `ResourceAiAgent.posture` JSON object,
/// following `parseResourceAiAgentPosture`'s strict validation rules.
fn parse_posture_details(posture: Option<&Value>) -> HashMap<String, String> {
    let mut details = HashMap::new();
    let Some(raw) = posture.and_then(Value::as_object) else {
        return details;
    };
    let Some(resource_type) = raw.get("resourceType").and_then(Value::as_str) else {
        return details;
    };
    if AiResourceType::from_wire_name(resource_type).is_none() {
        return details;
    }
    let Some(identifier) = raw.get("resourceIdentifier").and_then(Value::as_str) else {
        return details;
    };
    let identifier = js::trim(identifier);
    if identifier.is_empty() || js::length(identifier) > MAX_POSTURE_STRING_LENGTH {
        return details;
    }
    let Some(raw_details) = raw.get("details").and_then(Value::as_object) else {
        return details;
    };

    let mut count = 0usize;
    for (key, value) in raw_details {
        if count >= MAX_POSTURE_LIST_ENTRIES {
            break;
        }
        if key.is_empty()
            || js::length(key) > MAX_POSTURE_STRING_LENGTH
            || matches!(key.as_str(), "__proto__" | "constructor" | "prototype")
        {
            continue;
        }
        match value {
            Value::String(text) => {
                let capped = js::slice(text, MAX_POSTURE_STRING_LENGTH);
                details.insert(key.clone(), js::trim(capped).to_string());
                count += 1;
            }
            Value::Number(num) if num.as_f64().is_some_and(f64::is_finite) => {
                count += 1;
            }
            Value::Bool(_) | Value::Null => {
                count += 1;
            }
            _ => {}
        }
    }

    details
}

/// The role a role's ARN names (`arn:aws:iam::123:role/path/Name` -> `"Name"`), or `""`
/// (`roleNameOfRoleArn`).
fn role_name_of_role_arn(arn: &str) -> &str {
    let marker = ":role/";
    let Some(index) = arn.find(marker) else {
        return "";
    };
    let path = &arn[index + marker.len()..];
    path.rsplit('/').next().unwrap_or("")
}

fn unique_lower(values: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for value in values {
        let normalized = js::trim(&value).to_lowercase();
        if !normalized.is_empty() && seen.insert(normalized.clone()) {
            out.push(normalized);
        }
    }
    out
}

/// Returns the Cloud AI agent's identities in its cloud: default setup names plus any identities
/// reported in `posture` (`getCloudAiAgentPrincipals`).
pub fn get_cloud_ai_agent_principals(
    provider: CloudProvider,
    account_id: &str,
    posture: Option<&Value>,
) -> CloudAiAgentPrincipals {
    let account_id = js::trim(account_id).to_string();
    let details = parse_posture_details(posture);
    let detail = |key: &str| details.get(key).map_or("", String::as_str);

    let mut principals = CloudAiAgentPrincipals {
        provider,
        account_id,
        aws_role_names: Vec::new(),
        azure_principal_ids: Vec::new(),
        gcp_service_accounts: Vec::new(),
    };

    match provider {
        CloudProvider::Aws => {
            let mut names = vec![
                AWS_CLOUD_AI_AGENT_WRITE_ROLE_NAME.to_string(),
                AWS_CLOUD_AI_AGENT_TASK_ROLE_NAME.to_string(),
                role_name_of_role_arn(detail("awsWriteRoleArn")).to_string(),
            ];
            if let Some(assumed) = parse_assumed_role_arn(detail("awsPrincipalArn")) {
                names.push(assumed.role_name);
            }
            principals.aws_role_names = unique_lower(names);
        }
        CloudProvider::Azure => {
            principals.azure_principal_ids = unique_lower([
                detail("azurePrincipalId").to_string(),
                detail("azureWritePrincipalId").to_string(),
            ]);
        }
        CloudProvider::Gcp => {
            let mut accounts = Vec::new();
            if !principals.account_id.is_empty() {
                accounts.push(gcp_service_account_email(
                    GCP_CLOUD_AI_AGENT_SERVICE_ACCOUNT_ID,
                    &principals.account_id,
                ));
                accounts.push(gcp_service_account_email(
                    GCP_CLOUD_AI_AGENT_WRITE_SERVICE_ACCOUNT_ID,
                    &principals.account_id,
                ));
            }
            accounts.push(detail("gcpServiceAccount").to_string());
            accounts.push(detail("gcpWriteServiceAccount").to_string());
            principals.gcp_service_accounts = unique_lower(accounts);
        }
    }

    principals
}

/// Whether the account's Cloud AI agent made `change` (`isCloudAiAgentChange`).
pub fn is_cloud_ai_agent_change(change: &CloudChange, principals: &CloudAiAgentPrincipals) -> bool {
    if change.kind != ChangeKind::Change
        || cloud_provider_of(&change.provider) != Some(principals.provider)
    {
        return false;
    }

    let raw_identity = match principals.provider {
        CloudProvider::Aws => change.actor_identity.as_deref().unwrap_or(""),
        CloudProvider::Azure | CloudProvider::Gcp => change.actor.as_str(),
    };
    let identity = js::trim(raw_identity);
    if identity.is_empty() {
        return false;
    }

    match principals.provider {
        CloudProvider::Aws => {
            let Some(session) = parse_assumed_role_arn(identity) else {
                return false;
            };
            session.account_id == principals.account_id
                && principals
                    .aws_role_names
                    .iter()
                    .any(|role| role == &session.role_name.to_lowercase())
        }
        CloudProvider::Azure => {
            let lowered = identity.to_lowercase();
            principals
                .azure_principal_ids
                .iter()
                .any(|id| id == &lowered)
        }
        CloudProvider::Gcp => {
            let lowered = identity.to_lowercase();
            principals
                .gcp_service_accounts
                .iter()
                .any(|sa| sa == &lowered)
        }
    }
}

/// Picks the agent job that made `change`, or `None` (`pickCloudAiChangeJob`).
pub fn pick_cloud_ai_change_job(
    change: &CloudChange,
    resource_row_id: Option<Uuid>,
    jobs: &[CloudAiChangeJob],
    now: DateTime<Utc>,
) -> Option<CloudAiChangeJob> {
    let provider = cloud_provider_of(&change.provider)?;
    let time = change.time.timestamp_millis();
    let running: Vec<&CloudAiChangeJob> = jobs
        .iter()
        .filter(|job| {
            let to = job.to.unwrap_or(now).timestamp_millis();
            time >= job
                .from
                .timestamp_millis()
                .saturating_sub(CLOUD_AI_CHANGE_CLOCK_SLACK_MS)
                && time <= to.saturating_add(CLOUD_AI_CHANGE_CLOCK_SLACK_MS)
        })
        .collect();

    if running.is_empty() {
        return None;
    }

    let names_target = |job: &&CloudAiChangeJob| -> bool {
        if resource_row_id.is_some() && job.target_row_id == resource_row_id {
            return true;
        }
        let Some(target_id) = job.target_id.as_deref() else {
            return false;
        };
        change
            .resources
            .iter()
            .any(|resource| is_same_cloud_resource_id(provider, &resource.id, target_id))
    };

    let on_target: Vec<&CloudAiChangeJob> = running.iter().copied().filter(names_target).collect();
    let candidates: Vec<&CloudAiChangeJob> = if !on_target.is_empty() {
        on_target
    } else if running.len() == 1 {
        running
    } else {
        Vec::new()
    };

    let mut iter = candidates.into_iter();
    let mut latest = iter.next()?;
    for candidate in iter {
        if candidate.from.timestamp_millis() > latest.from.timestamp_millis() {
            latest = candidate;
        }
    }
    Some(latest.clone())
}

/// Converts a stored `RunnerJob` into a [`CloudAiChangeJob`], returning `None` for dry runs,
/// reads, or jobs that never ran (`toCloudAiChangeJob`).
pub fn to_cloud_ai_change_job(
    job: &StoredRunnerJob,
    provider: CloudProvider,
    index: &ResourceIndex,
    suggestion: Option<&StoredSuggestion>,
) -> Option<CloudAiChangeJob> {
    let payload = job.payload.as_ref().and_then(Value::as_object);
    let tier = payload
        .and_then(|obj| obj.get("tier"))
        .and_then(Value::as_str);

    if job.step_id.starts_with(DRY_RUN_COMMAND_STEP_ID_PREFIX)
        || tier == Some(ResourceCommandTier::Read.as_str())
        || !RAN_STATUSES.contains(&job.status.as_str())
    {
        return None;
    }

    let from = job.started_at.or(job.claimed_at).unwrap_or(job.created_at);

    let parsed = payload
        .and_then(|obj| obj.get("args"))
        .and_then(Value::as_array)
        .and_then(|args| {
            let mut argv = Vec::with_capacity(args.len() + 1);
            argv.push(CLOUD_PROGRAM.to_string());
            for item in args {
                argv.push(item.as_str()?.to_string());
            }
            parse_cloud_command(provider, &argv).ok()
        });

    let target_id = parsed
        .and_then(|cmd| cmd.resource)
        .map(|res| res.id)
        .filter(|id| !id.is_empty());
    let target_row_id = target_id
        .as_deref()
        .and_then(|id| {
            index.find(&TouchedResource {
                id: id.to_string(),
                resource_type: None,
            })
        })
        .map(|entry| entry.id);

    Some(CloudAiChangeJob {
        job_id: job.id,
        step: if job.step_id.starts_with(ROLLBACK_COMMAND_STEP_ID_PREFIX) {
            CloudAiChangeStep::Rollback
        } else {
            CloudAiChangeStep::Fix
        },
        from,
        to: job.completed_at,
        target_id,
        target_row_id,
        suggestion_id: job.auto_remediation_suggestion_id,
        ai_run_id: job.ai_run_id,
        incident_id: suggestion.and_then(|s| s.incident_id),
        alert_id: suggestion.and_then(|s| s.alert_id),
    })
}

/// Reads the Cloud AI attribution context for one account's batch of changes
/// (`CloudAiChangeAttributionReader.read`). Never fails: database errors degrade gracefully.
#[allow(clippy::too_many_arguments)]
pub async fn read_attribution(
    pool: &PgPool,
    project_id: Uuid,
    provider_str: &str,
    account_record_id: Uuid,
    account_id: &str,
    changes: &[&CloudChange],
    index: &ResourceIndex,
    now: DateTime<Utc>,
) -> CloudAiChangeAttribution {
    let Some(provider) = cloud_provider_of(provider_str) else {
        return CloudAiChangeAttribution::nothing();
    };
    let resource_type = ai_resource_type_of(provider);

    let any_named = changes.iter().any(|change| {
        change.kind == ChangeKind::Change
            && match provider {
                CloudProvider::Aws => change
                    .actor_identity
                    .as_deref()
                    .is_some_and(|s| !s.is_empty()),
                CloudProvider::Azure | CloudProvider::Gcp => !change.actor.is_empty(),
            }
    });
    if !any_named {
        return CloudAiChangeAttribution::nothing();
    }

    let posture: Option<Value> = match sqlx::query_scalar::<_, Option<Value>>(
        r#"SELECT "posture"
           FROM "ResourceAiAgent"
           WHERE "projectId" = $1 AND "resourceType" = $2 AND "resourceId" = $3
             AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(resource_type.info().wire_name)
    .bind(account_record_id)
    .fetch_optional(pool)
    .await
    {
        Ok(found) => found.flatten(),
        Err(error) => {
            tracing::debug!(
                "Cloud changes of account {account_record_id}: its AI agent could not be read: {error}"
            );
            None
        }
    };

    let principals = get_cloud_ai_agent_principals(provider, account_id, posture.as_ref());
    let agent_changes: Vec<&CloudChange> = changes
        .iter()
        .copied()
        .filter(|change| is_cloud_ai_agent_change(change, &principals))
        .collect();

    if agent_changes.is_empty() {
        return CloudAiChangeAttribution::nothing();
    }

    let jobs = read_jobs(
        pool,
        project_id,
        provider,
        resource_type,
        account_record_id,
        &agent_changes,
        index,
    )
    .await;

    CloudAiChangeAttribution {
        principals: Some(principals),
        jobs,
        now,
    }
}

async fn read_jobs(
    pool: &PgPool,
    project_id: Uuid,
    provider: CloudProvider,
    resource_type: AiResourceType,
    account_record_id: Uuid,
    agent_changes: &[&CloudChange],
    index: &ResourceIndex,
) -> Vec<CloudAiChangeJob> {
    let Some(min_time) = agent_changes.iter().map(|c| c.time).min() else {
        return Vec::new();
    };
    let Some(max_time) = agent_changes.iter().map(|c| c.time).max() else {
        return Vec::new();
    };
    let since = min_time - ChronoDuration::milliseconds(CLOUD_AI_CHANGE_JOB_LOOK_BACK_MS);
    let until = max_time + ChronoDuration::milliseconds(CLOUD_AI_CHANGE_CLOCK_SLACK_MS);

    let rows = match sqlx::query(
        r#"SELECT "_id", "stepId", "payload", "status", "aiRunId",
                  "autoRemediationSuggestionId", "createdAt", "claimedAt",
                  "startedAt", "completedAt"
           FROM "RunnerJob"
           WHERE "projectId" = $1
             AND "resourceType" = $2
             AND "resourceId" = $3
             AND "origin" = 'AiRemediation'
             AND "stepType" = 'ResourceCommand'
             AND "createdAt" >= $4
             AND "createdAt" <= $5
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT $6"#,
    )
    .bind(project_id)
    .bind(resource_type.info().wire_name)
    .bind(account_record_id)
    .bind(since)
    .bind(until)
    .bind(CLOUD_AI_CHANGE_JOB_LIMIT)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(
                "Cloud changes of account {account_record_id}: OneUptime AI's jobs could not be read, so its changes are marked without their fix: {error}"
            );
            return Vec::new();
        }
    };

    let mut stored_jobs = Vec::with_capacity(rows.len());
    let mut suggestion_ids = Vec::new();
    let mut seen_suggestions = HashSet::new();

    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let Ok(created_at) = row.try_get::<DateTime<Utc>, _>("createdAt") else {
            continue;
        };
        let suggestion_id: Option<Uuid> = row.try_get("autoRemediationSuggestionId").ok().flatten();
        if let Some(sid) = suggestion_id {
            if seen_suggestions.insert(sid) {
                suggestion_ids.push(sid);
            }
        }
        stored_jobs.push(StoredRunnerJob {
            id,
            step_id: row
                .try_get::<Option<String>, _>("stepId")
                .ok()
                .flatten()
                .unwrap_or_default(),
            payload: row.try_get::<Option<Value>, _>("payload").ok().flatten(),
            status: row
                .try_get::<Option<String>, _>("status")
                .ok()
                .flatten()
                .unwrap_or_default(),
            ai_run_id: row.try_get("aiRunId").ok().flatten(),
            auto_remediation_suggestion_id: suggestion_id,
            created_at,
            claimed_at: row.try_get("claimedAt").ok().flatten(),
            started_at: row.try_get("startedAt").ok().flatten(),
            completed_at: row.try_get("completedAt").ok().flatten(),
        });
    }

    let suggestions_map: HashMap<Uuid, StoredSuggestion> = if suggestion_ids.is_empty() {
        HashMap::new()
    } else {
        match sqlx::query(
            r#"SELECT fix."_id", incident."_id" AS "incidentId", alert."_id" AS "alertId"
               FROM "AutoRemediationSuggestion" fix
               LEFT JOIN "Incident" incident
                 ON incident."_id" = fix."incidentId" AND incident."isPrivate" IS NOT TRUE
               LEFT JOIN "Alert" alert
                 ON alert."_id" = fix."alertId" AND alert."isPrivate" IS NOT TRUE
               WHERE fix."projectId" = $1 AND fix."_id" = ANY($2) AND fix."deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&suggestion_ids)
        .fetch_all(pool)
        .await
        {
            Ok(rows) => {
                let mut map = HashMap::with_capacity(rows.len());
                for row in rows {
                    if let Ok(id) = row.try_get::<Uuid, _>("_id") {
                        map.insert(
                            id,
                            StoredSuggestion {
                                id,
                                incident_id: row.try_get("incidentId").ok().flatten(),
                                alert_id: row.try_get("alertId").ok().flatten(),
                            },
                        );
                    }
                }
                map
            }
            Err(error) => {
                tracing::error!(
                    "Cloud changes of account {account_record_id}: OneUptime AI's jobs could not be read, so its changes are marked without their fix: {error}"
                );
                return Vec::new();
            }
        }
    };

    let mut jobs = Vec::new();
    for stored in &stored_jobs {
        let suggestion = stored
            .auto_remediation_suggestion_id
            .and_then(|sid| suggestions_map.get(&sid));
        if let Some(job) = to_cloud_ai_change_job(stored, provider, index, suggestion) {
            jobs.push(job);
        }
    }
    jobs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_reads::changes::IndexedResource;
    use serde_json::json;

    const ACCOUNT: &str = "123456789012";
    const AZURE_SUB: &str = "d0cfe6b2-9ac0-4464-9919-dccaee2e48c0";
    const AZURE_AGENT_OID: &str = "9f3c2b1a-0d4e-4f5a-8b6c-7d8e9f0a1b2c";
    const AZURE_WRITE_OID: &str = "6d5c4b3a-2f1e-4d0c-9b8a-7f6e5d4c3b2a";
    const GCP_PROJECT: &str = "acme-prod";

    fn service_arn() -> String {
        format!("arn:aws:ecs:us-east-1:{ACCOUNT}:service/prod/checkout-api")
    }

    fn queue_arn() -> String {
        format!("arn:aws:sqs:us-east-1:{ACCOUNT}:orders")
    }

    fn write_session() -> String {
        format!(
            "arn:aws:sts::{ACCOUNT}:assumed-role/{AWS_CLOUD_AI_AGENT_WRITE_ROLE_NAME}/oneuptime-ai-scale-out-1a2b3c4d"
        )
    }

    fn base_time() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-11-03T10:00:00.000Z")
            .map(|t| t.with_timezone(&Utc))
            .unwrap_or_default()
    }

    fn at_secs(seconds: i64) -> DateTime<Utc> {
        base_time() + ChronoDuration::seconds(seconds)
    }

    fn posture(details: Value) -> Value {
        json!({
            "resourceType": "AwsAccount",
            "resourceIdentifier": ACCOUNT,
            "allowWrites": true,
            "writeTargets": [],
            "protectedTargets": [],
            "reachable": true,
            "details": details,
        })
    }

    fn aws_change() -> CloudChange {
        CloudChange {
            kind: ChangeKind::Change,
            provider: "aws".to_string(),
            account_id: ACCOUNT.to_string(),
            region: "us-east-1".to_string(),
            time: base_time(),
            event_id: "evt-1".to_string(),
            operation: "ecs:UpdateService".to_string(),
            actor: "oneuptime-ai-scale-out-1a2b3c4d".to_string(),
            actor_identity: Some(write_session()),
            actor_session: None,
            grants_access: None,
            changes_posture: None,
            removes_protection: None,
            resources: vec![TouchedResource {
                id: service_arn(),
                resource_type: None,
            }],
            failed: false,
            title: None,
            description: None,
        }
    }

    #[test]
    fn principals_for_aws_azure_and_gcp() {
        let aws = get_cloud_ai_agent_principals(
            CloudProvider::Aws,
            ACCOUNT,
            Some(&posture(json!({
                "awsWriteRoleArn": format!("arn:aws:iam::{ACCOUNT}:role/platform/TeamAiWrite"),
                "awsPrincipalArn": format!("arn:aws:sts::{ACCOUNT}:assumed-role/TeamAiTask/2f9c0e1d"),
            }))),
        );
        assert_eq!(
            aws.aws_role_names,
            vec![
                "oneuptimeaiagentwrite",
                "oneuptimeaiagenttask",
                "teamaiwrite",
                "teamaitask",
            ]
        );
        assert!(aws.azure_principal_ids.is_empty());
        assert!(aws.gcp_service_accounts.is_empty());

        let azure = get_cloud_ai_agent_principals(
            CloudProvider::Azure,
            AZURE_SUB,
            Some(&posture(json!({
                "azurePrincipalId": AZURE_AGENT_OID.to_uppercase(),
                "azureWritePrincipalId": AZURE_WRITE_OID.to_uppercase(),
            }))),
        );
        assert_eq!(
            azure.azure_principal_ids,
            vec![AZURE_AGENT_OID, AZURE_WRITE_OID]
        );

        let azure_empty = get_cloud_ai_agent_principals(CloudProvider::Azure, AZURE_SUB, None);
        assert!(azure_empty.azure_principal_ids.is_empty());

        let gcp = get_cloud_ai_agent_principals(
            CloudProvider::Gcp,
            GCP_PROJECT,
            Some(&posture(json!({
                "gcpServiceAccount": "Team-AI@acme-prod.iam.gserviceaccount.com",
                "gcpWriteServiceAccount": "Team-AI-Write@acme-prod.iam.gserviceaccount.com",
            }))),
        );
        assert_eq!(
            gcp.gcp_service_accounts,
            vec![
                "oneuptime-ai-agent@acme-prod.iam.gserviceaccount.com",
                "oneuptime-ai-agent-write@acme-prod.iam.gserviceaccount.com",
                "team-ai@acme-prod.iam.gserviceaccount.com",
                "team-ai-write@acme-prod.iam.gserviceaccount.com",
            ]
        );
    }

    #[test]
    fn recognizes_agent_changes_across_all_three_clouds_and_rejects_impostors() {
        let aws = get_cloud_ai_agent_principals(CloudProvider::Aws, ACCOUNT, None);
        assert!(is_cloud_ai_agent_change(&aws_change(), &aws));

        // Task role + gov partition.
        let mut gov = aws_change();
        gov.actor_identity = Some(format!(
            "arn:aws-us-gov:sts::{ACCOUNT}:assumed-role/{AWS_CLOUD_AI_AGENT_TASK_ROLE_NAME}/abc"
        ));
        assert!(is_cloud_ai_agent_change(&gov, &aws));

        // Person / wrong role / wrong account / role ARN (not session) / missing identity / health.
        for bad in [
            CloudChange {
                actor_identity: Some(format!("arn:aws:iam::{ACCOUNT}:user/maya.lopez")),
                ..aws_change()
            },
            CloudChange {
                actor_identity: Some(format!(
                    "arn:aws:sts::{ACCOUNT}:assumed-role/Admins/oneuptime-ai-scale-out-1a2b3c4d"
                )),
                ..aws_change()
            },
            CloudChange {
                actor_identity: Some(format!(
                    "arn:aws:sts::999999999999:assumed-role/{AWS_CLOUD_AI_AGENT_WRITE_ROLE_NAME}/x"
                )),
                ..aws_change()
            },
            CloudChange {
                actor_identity: Some(format!(
                    "arn:aws:iam::{ACCOUNT}:role/{AWS_CLOUD_AI_AGENT_WRITE_ROLE_NAME}"
                )),
                ..aws_change()
            },
            CloudChange {
                actor_identity: None,
                ..aws_change()
            },
            CloudChange {
                kind: ChangeKind::Health,
                ..aws_change()
            },
        ] {
            assert!(!is_cloud_ai_agent_change(&bad, &aws), "{bad:?}");
        }

        // Azure: case-insensitive match on actor.
        let azure = get_cloud_ai_agent_principals(
            CloudProvider::Azure,
            AZURE_SUB,
            Some(&posture(json!({
                "azurePrincipalId": AZURE_AGENT_OID,
                "azureWritePrincipalId": AZURE_WRITE_OID,
            }))),
        );
        let mut az_change = aws_change();
        az_change.provider = "azure".to_string();
        az_change.account_id = AZURE_SUB.to_string();
        az_change.actor_identity = None;
        az_change.actor = AZURE_WRITE_OID.to_uppercase();
        assert!(is_cloud_ai_agent_change(&az_change, &azure));
        az_change.actor = "deployer@contoso.com".to_string();
        assert!(!is_cloud_ai_agent_change(&az_change, &azure));

        // GCP: default and write service accounts in this project only.
        let gcp = get_cloud_ai_agent_principals(CloudProvider::Gcp, GCP_PROJECT, None);
        let mut gcp_change = aws_change();
        gcp_change.provider = "gcp".to_string();
        gcp_change.account_id = GCP_PROJECT.to_string();
        gcp_change.actor_identity = None;
        gcp_change.actor = "oneuptime-ai-agent-write@acme-prod.iam.gserviceaccount.com".to_string();
        assert!(is_cloud_ai_agent_change(&gcp_change, &gcp));
        gcp_change.actor = "oneuptime-ai-agent@other-project.iam.gserviceaccount.com".to_string();
        assert!(!is_cloud_ai_agent_change(&gcp_change, &gcp));
    }

    #[test]
    fn picks_job_with_clock_slack_target_disambiguation_and_tie_breaking() {
        let service_row = Uuid::new_v4();
        let queue_row = Uuid::new_v4();
        let job1_id = Uuid::new_v4();
        let job2_id = Uuid::new_v4();
        let base_job = CloudAiChangeJob {
            job_id: job1_id,
            step: CloudAiChangeStep::Fix,
            from: at_secs(0),
            to: Some(at_secs(60)),
            target_id: Some(service_arn()),
            target_row_id: Some(service_row),
            suggestion_id: None,
            ai_run_id: None,
            incident_id: None,
            alert_id: None,
        };

        // Clock slack boundaries (-120s and +180s included, -126s and +186s excluded).
        let pick_at = |secs: i64| {
            let mut change = aws_change();
            change.time = at_secs(secs);
            pick_cloud_ai_change_job(
                &change,
                Some(service_row),
                std::slice::from_ref(&base_job),
                at_secs(3600),
            )
        };
        assert!(pick_at(-120).is_some());
        assert!(pick_at(180).is_some());
        assert!(pick_at(-121).is_none());
        assert!(pick_at(181).is_none());

        // Still running holds until now + slack.
        let running = CloudAiChangeJob {
            to: None,
            ..base_job.clone()
        };
        let mut c9 = aws_change();
        c9.time = at_secs(9 * 60);
        assert!(pick_cloud_ai_change_job(
            &c9,
            Some(service_row),
            std::slice::from_ref(&running),
            at_secs(10 * 60)
        )
        .is_some());
        let mut c15 = aws_change();
        c15.time = at_secs(15 * 60);
        assert!(
            pick_cloud_ai_change_job(&c15, Some(service_row), &[running], at_secs(10 * 60))
                .is_none()
        );

        // Two jobs at once: disambiguated by target row or target ID; ambiguous if change names none.
        let queue_job = CloudAiChangeJob {
            job_id: job2_id,
            target_id: Some(queue_arn()),
            target_row_id: Some(queue_row),
            from: at_secs(-30),
            ..base_job.clone()
        };
        assert_eq!(
            pick_cloud_ai_change_job(
                &aws_change(),
                Some(service_row),
                &[base_job.clone(), queue_job.clone()],
                at_secs(1800)
            )
            .map(|j| j.job_id),
            Some(job1_id)
        );
        let mut q_change = aws_change();
        q_change.resources = vec![TouchedResource {
            id: queue_arn(),
            resource_type: None,
        }];
        assert_eq!(
            pick_cloud_ai_change_job(
                &q_change,
                None,
                &[base_job.clone(), queue_job.clone()],
                at_secs(1800)
            )
            .map(|j| j.job_id),
            Some(job2_id)
        );
        let mut unnamed = aws_change();
        unnamed.resources.clear();
        assert!(pick_cloud_ai_change_job(
            &unnamed,
            None,
            &[base_job.clone(), queue_job],
            at_secs(1800)
        )
        .is_none());

        // Single job running explains a change on a second target.
        assert_eq!(
            pick_cloud_ai_change_job(
                &q_change,
                Some(queue_row),
                std::slice::from_ref(&base_job),
                at_secs(1800)
            )
            .map(|j| j.job_id),
            Some(job1_id)
        );

        // Two jobs on same resource: latest `from` wins.
        let newer = CloudAiChangeJob {
            job_id: job2_id,
            from: at_secs(30),
            ..base_job.clone()
        };
        assert_eq!(
            pick_cloud_ai_change_job(
                &aws_change(),
                Some(service_row),
                &[base_job, newer],
                at_secs(1800)
            )
            .map(|j| j.job_id),
            Some(job2_id)
        );
    }

    #[test]
    fn converts_stored_job_and_excludes_dry_runs_reads_and_unrun_statuses() {
        let service_row = Uuid::new_v4();
        let suggestion_id = Uuid::new_v4();
        let incident_id = Uuid::new_v4();
        let ai_run_id = Uuid::new_v4();
        let index = ResourceIndex::new(&[IndexedResource {
            id: service_row,
            name: "checkout-api".to_string(),
            provider_resource_id: service_arn(),
            resource_type: "AWS::ECS::Service".to_string(),
        }]);
        let stored = StoredRunnerJob {
            id: Uuid::new_v4(),
            step_id: "ai-approved-1".to_string(),
            payload: Some(json!({
                "resourceType": "AwsAccount",
                "program": "cloud",
                "args": ["scale-out", service_arn(), "--count", "8"],
                "tier": "SafeWrite",
            })),
            status: "Succeeded".to_string(),
            ai_run_id: Some(ai_run_id),
            auto_remediation_suggestion_id: Some(suggestion_id),
            created_at: at_secs(-120),
            claimed_at: Some(at_secs(-60)),
            started_at: Some(at_secs(-60)),
            completed_at: Some(at_secs(60)),
        };
        let suggestion = StoredSuggestion {
            id: suggestion_id,
            incident_id: Some(incident_id),
            alert_id: None,
        };
        let converted =
            to_cloud_ai_change_job(&stored, CloudProvider::Aws, &index, Some(&suggestion));
        assert_eq!(
            converted.as_ref().map(|j| (
                j.step,
                j.target_id.as_deref(),
                j.target_row_id,
                j.incident_id,
                j.alert_id
            )),
            Some((
                CloudAiChangeStep::Fix,
                Some(service_arn().as_str()),
                Some(service_row),
                Some(incident_id),
                None,
            ))
        );

        let rollback = StoredRunnerJob {
            step_id: "ai-rollback-1".to_string(),
            ..stored.clone()
        };
        assert_eq!(
            to_cloud_ai_change_job(&rollback, CloudProvider::Aws, &index, None).map(|j| j.step),
            Some(CloudAiChangeStep::Rollback)
        );

        for excluded in [
            StoredRunnerJob {
                step_id: "ai-dry-run-1".to_string(),
                ..stored.clone()
            },
            StoredRunnerJob {
                payload: Some(json!({ "tier": "Read", "args": ["describe", service_arn()] })),
                ..stored.clone()
            },
            StoredRunnerJob {
                status: "Pending".to_string(),
                ..stored.clone()
            },
            StoredRunnerJob {
                status: "TimedOut".to_string(),
                ..stored.clone()
            },
            StoredRunnerJob {
                status: "Cancelled".to_string(),
                ..stored
            },
        ] {
            assert!(to_cloud_ai_change_job(&excluded, CloudProvider::Aws, &index, None).is_none());
        }
    }
}
