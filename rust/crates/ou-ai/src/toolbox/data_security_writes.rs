//! Affected-resource linking, Security Playbook execution, and Data Security mutation tools
//! on [`PgClickHouseToolExecutor`] (`#16084`), all routed through [`ou_db_pg::PgService`]
//! under the caller's [`ou_db_pg::InteractionProps`].

use super::action_tools::{
    format_db_error, opt_arg_uuid, pg_select, pg_table, row_bool, row_str, row_uuid,
};
use super::*;
use crate::agentic::ToolExecutionOutcome;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, NaiveDate, SecondsFormat, Utc};
use ou_db_pg::{InteractionProps, PgService};
use regex_automata::meta::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, OnceLock};
use uuid::Uuid;

pub(super) const MAX_OWNER_CHANGES: usize = 10;
const MAX_REASON_LENGTH: usize = 500;
const MAX_ACCEPTANCE_IN_DAYS: i64 = 365;
const DEFAULT_ACCEPTANCE_IN_DAYS: i64 = 90;

/// What a store's Fix it from here can do, by the names the model is told and the store's
/// timeline shows (`ALL_DATA_SECURITY_RESPONSE_ACTIONS`).
pub(super) const RESPONSE_ACTION_NAMES: [&str; 8] = [
    "Block public access",
    "Revoke sharing",
    "Turn on versioning",
    "Turn on soft delete",
    "Turn off object ACLs",
    "Turn on uniform access",
    "Require secure transfer",
    "Turn on point-in-time recovery",
];

/// The action names `respond_on_data_store` takes, in lowercase with a dash between words: those
/// of [`RESPONSE_ACTION_NAMES`], then other words for four of them. The
/// [`DataStoreResponseBackend`] runs each of them.
pub const VALID_RESPONSE_ACTIONS: &[&str] = &[
    "block-public-access",
    "revoke-sharing",
    "turn-on-versioning",
    "turn-on-soft-delete",
    "turn-off-object-acls",
    "turn-on-uniform-access",
    "require-secure-transfer",
    "turn-on-point-in-time-recovery",
    "enable-versioning",
    "enable-backup",
    "disable-public-snapshot",
    "enforce-tls",
];

/// Request passed to [`DataStoreResponseBackend::execute_response`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataStoreResponseRequest {
    pub project_id: Uuid,
    pub data_store_id: Uuid,
    pub data_store_name: String,
    pub data_store_kind: String,
    pub action: String,
    /// The person it is run as, whom the store's timeline and the issue's name.
    pub user_id: Option<String>,
    pub data_security_issue_id: Option<Uuid>,
    pub cloud_connection_id: Option<Uuid>,
    pub cloud_account_id: Option<Uuid>,
}

/// Result returned by [`DataStoreResponseBackend::execute_response`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataStoreResponseResult {
    pub action: String,
    pub summary: String,
    pub undo_instructions: Option<String>,
}

/// Abstraction for cloud remediation responses executed by `respond_on_data_store`.
#[async_trait]
pub trait DataStoreResponseBackend: Send + Sync + std::fmt::Debug {
    /// Executes one validated remediation response on a connected cloud data store.
    async fn execute_response(
        &self,
        request: DataStoreResponseRequest,
    ) -> Result<DataStoreResponseResult, String>;
}

static INSTALLED_DATA_STORE_RESPONDER: OnceLock<Arc<dyn DataStoreResponseBackend>> =
    OnceLock::new();

/// Installs the process-wide [`DataStoreResponseBackend`].
pub fn install_data_store_response_backend(backend: Arc<dyn DataStoreResponseBackend>) {
    let _ = INSTALLED_DATA_STORE_RESPONDER.set(backend);
}

/// Returns the installed process-wide [`DataStoreResponseBackend`], if any.
pub fn installed_data_store_response_backend() -> Option<Arc<dyn DataStoreResponseBackend>> {
    INSTALLED_DATA_STORE_RESPONDER.get().cloned()
}

/// Request passed to [`DataSecurityProposalBackend::approve_proposal`].
#[derive(Debug, Clone)]
pub struct ApproveDataSecurityProposalRequest {
    pub project_id: Uuid,
    pub proposal_id: Uuid,
    pub expected_plan_fingerprint: Option<String>,
    pub props: InteractionProps,
}

/// Request passed to [`DataSecurityProposalBackend::dismiss_proposal`].
#[derive(Debug, Clone)]
pub struct DismissDataSecurityProposalRequest {
    pub project_id: Uuid,
    pub proposal_id: Uuid,
    pub reason: String,
    pub props: InteractionProps,
}

/// Outcome returned by [`DataSecurityProposalBackend`] (`DataSecurityAiProposalActionResult`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataSecurityProposalDecisionResult {
    pub proposal_id: Uuid,
    pub status: String,
    pub waits_for_second_approval: bool,
}

/// Abstraction for approving (with two-person approval + live execution) and dismissing
/// `DataSecurityAiProposal` records from Ask AI (`decide_data_security_proposal`), backed by
/// `ou_domain_platform::data_security::ai::proposal_actions` in `ou-app` (`A4-T8-02`).
#[async_trait]
pub trait DataSecurityProposalBackend: Send + Sync + std::fmt::Debug {
    /// Approves a proposal under `request.props`, enforcing two-person approval and executing
    /// `apply_approved_action` when approved.
    async fn approve_proposal(
        &self,
        request: ApproveDataSecurityProposalRequest,
    ) -> Result<DataSecurityProposalDecisionResult, String>;

    /// Dismisses a proposal with `request.reason` under `request.props`.
    async fn dismiss_proposal(
        &self,
        request: DismissDataSecurityProposalRequest,
    ) -> Result<DataSecurityProposalDecisionResult, String>;
}

static INSTALLED_DATA_SECURITY_PROPOSAL_BACKEND: OnceLock<Arc<dyn DataSecurityProposalBackend>> =
    OnceLock::new();

/// Installs the process-wide [`DataSecurityProposalBackend`].
pub fn install_data_security_proposal_backend(backend: Arc<dyn DataSecurityProposalBackend>) {
    let _ = INSTALLED_DATA_SECURITY_PROPOSAL_BACKEND.set(backend);
}

/// Returns the installed process-wide [`DataSecurityProposalBackend`], if any.
pub fn installed_data_security_proposal_backend() -> Option<Arc<dyn DataSecurityProposalBackend>> {
    INSTALLED_DATA_SECURITY_PROPOSAL_BACKEND.get().cloned()
}

struct AffectedKindSpec {
    resource_table: &'static str,
    relation_prop: &'static str,
    incident_join_table: &'static str,
    alert_join_table: Option<&'static str>,
    target_fk_col: &'static str,
}

fn affected_kind_spec(raw: &str) -> Option<AffectedKindSpec> {
    let key: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    Some(match key.as_str() {
        "host" => AffectedKindSpec {
            resource_table: "Host",
            relation_prop: "hosts",
            incident_join_table: "IncidentHost",
            alert_join_table: Some("AlertHost"),
            target_fk_col: "hostId",
        },
        "service" | "telemetryservice" => AffectedKindSpec {
            resource_table: "Service",
            relation_prop: "services",
            incident_join_table: "IncidentService",
            alert_join_table: Some("AlertService"),
            target_fk_col: "serviceId",
        },
        "monitor" => AffectedKindSpec {
            resource_table: "Monitor",
            relation_prop: "monitors",
            incident_join_table: "IncidentMonitor",
            alert_join_table: None,
            target_fk_col: "monitorId",
        },
        "kubernetescluster" => AffectedKindSpec {
            resource_table: "KubernetesCluster",
            relation_prop: "kubernetesClusters",
            incident_join_table: "IncidentKubernetesCluster",
            alert_join_table: Some("AlertKubernetesCluster"),
            target_fk_col: "kubernetesClusterId",
        },
        "dockerhost" => AffectedKindSpec {
            resource_table: "DockerHost",
            relation_prop: "dockerHosts",
            incident_join_table: "IncidentDockerHost",
            alert_join_table: Some("AlertDockerHost"),
            target_fk_col: "dockerHostId",
        },
        "podmanhost" => AffectedKindSpec {
            resource_table: "PodmanHost",
            relation_prop: "podmanHosts",
            incident_join_table: "IncidentPodmanHost",
            alert_join_table: Some("AlertPodmanHost"),
            target_fk_col: "podmanHostId",
        },
        "dockerswarmcluster" => AffectedKindSpec {
            resource_table: "DockerSwarmCluster",
            relation_prop: "dockerSwarmClusters",
            incident_join_table: "IncidentDockerSwarmCluster",
            alert_join_table: Some("AlertDockerSwarmCluster"),
            target_fk_col: "dockerSwarmClusterId",
        },
        "proxmoxcluster" => AffectedKindSpec {
            resource_table: "ProxmoxCluster",
            relation_prop: "proxmoxClusters",
            incident_join_table: "IncidentProxmoxCluster",
            alert_join_table: Some("AlertProxmoxCluster"),
            target_fk_col: "proxmoxClusterId",
        },
        "openstackcloud" => AffectedKindSpec {
            resource_table: "OpenStackCloud",
            relation_prop: "openStackClouds",
            incident_join_table: "IncidentOpenStackCloud",
            alert_join_table: Some("AlertOpenStackCloud"),
            target_fk_col: "openStackCloudId",
        },
        "vmwarevcenter" => AffectedKindSpec {
            resource_table: "VMwareVCenter",
            relation_prop: "vmwareVCenters",
            incident_join_table: "IncidentVMwareVCenter",
            alert_join_table: Some("AlertVMwareVCenter"),
            target_fk_col: "vmwareVCenterId",
        },
        "xcpngpool" => AffectedKindSpec {
            resource_table: "XcpNgPool",
            relation_prop: "xcpNgPools",
            incident_join_table: "IncidentXcpNgPool",
            alert_join_table: Some("AlertXcpNgPool"),
            target_fk_col: "xcpNgPoolId",
        },
        "cephcluster" => AffectedKindSpec {
            resource_table: "CephCluster",
            relation_prop: "cephClusters",
            incident_join_table: "IncidentCephCluster",
            alert_join_table: Some("AlertCephCluster"),
            target_fk_col: "cephClusterId",
        },
        "storagearray" => AffectedKindSpec {
            resource_table: "StorageArray",
            relation_prop: "storageArrays",
            incident_join_table: "IncidentStorageArray",
            alert_join_table: Some("AlertStorageArray"),
            target_fk_col: "storageArrayId",
        },
        "iotfleet" => AffectedKindSpec {
            resource_table: "IoTFleet",
            relation_prop: "iotFleets",
            incident_join_table: "IncidentIoTFleet",
            alert_join_table: Some("AlertIoTFleet"),
            target_fk_col: "iotFleetId",
        },
        "databaseserver" => AffectedKindSpec {
            resource_table: "DatabaseServer",
            relation_prop: "databaseServers",
            incident_join_table: "IncidentDatabaseServer",
            alert_join_table: Some("AlertDatabaseServer"),
            target_fk_col: "databaseServerId",
        },
        "cloudresource" => AffectedKindSpec {
            resource_table: "CloudResource",
            relation_prop: "cloudResources",
            incident_join_table: "IncidentCloudResource",
            alert_join_table: Some("AlertCloudResource"),
            target_fk_col: "cloudResourceId",
        },
        "networkdevice" => AffectedKindSpec {
            resource_table: "NetworkDevice",
            relation_prop: "networkDevices",
            incident_join_table: "IncidentNetworkDevice",
            alert_join_table: Some("AlertNetworkDevice"),
            target_fk_col: "networkDeviceId",
        },
        _ => return None,
    })
}

fn string_array_arg(args: &Value, key: &str, max_len: usize) -> Vec<String> {
    args.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .take(max_len)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn clean_reason(raw: Option<&str>) -> String {
    raw.unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_REASON_LENGTH)
        .collect()
}

fn parse_accepted_until(raw: Option<&str>, now: DateTime<Utc>) -> Result<DateTime<Utc>, String> {
    let target = match raw {
        None => now + ChronoDuration::days(DEFAULT_ACCEPTANCE_IN_DAYS),
        Some(text) => {
            if let Ok(day) = NaiveDate::parse_from_str(text, "%Y-%m-%d") {
                day.and_hms_milli_opt(23, 59, 59, 999)
                    .map(|dt| dt.and_utc())
                    .ok_or_else(|| "acceptedUntil must be a valid date.".to_string())?
            } else {
                DateTime::parse_from_rfc3339(text)
                    .map(|dt| dt.with_timezone(&Utc))
                    .map_err(|_| {
                        "acceptedUntil must be a date such as 2027-03-31 or an ISO 8601 timestamp."
                            .to_string()
                    })?
            }
        }
    };
    if target <= now {
        return Err("acceptedUntil must be a day in the future.".to_string());
    }
    if target > now + ChronoDuration::days(MAX_ACCEPTANCE_IN_DAYS) {
        return Err(format!(
            "A risk can be accepted for at most {MAX_ACCEPTANCE_IN_DAYS} days: pick an earlier acceptedUntil."
        ));
    }
    Ok(target)
}

fn map_data_type_to_scrub_pattern(data_type_id: &str) -> &'static str {
    let lower = data_type_id.trim().to_ascii_lowercase();
    if lower.contains("email") {
        "email"
    } else if lower.contains("credit") || lower.contains("card") || lower.contains("pan") {
        "creditCard"
    } else if lower.contains("ssn") || lower.contains("social") {
        "ssn"
    } else if lower.contains("phone") {
        "phoneNumber"
    } else if lower.contains("postal") || lower.contains("zip") {
        "postalCode"
    } else if lower.contains("ip") {
        "ipAddress"
    } else if lower.contains("coord") || lower.contains("lat") || lower.contains("geo") {
        "coordinates"
    } else if lower.contains("secret") || lower.contains("token") || lower.contains("key") {
        "sensitiveKeys"
    } else {
        "namedKeys"
    }
}

fn validate_optional_regex(field: &str, pattern: Option<&str>) -> Result<(), String> {
    if let Some(p) = pattern {
        Regex::new(p).map_err(|e| format!("Invalid regular expression in {field}: {e}"))?;
    }
    Ok(())
}

impl PgClickHouseToolExecutor {
    /// Attaches validated affected resources to an existing `Incident` or `Alert` via `PgService`.
    pub(super) async fn tool_add_affected_resources(
        &self,
        args: &Value,
        is_incident: bool,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.require_writer()?;
        let (parent_table, parent_id_key, parent_fk_col, parent_label, action) = if is_incident {
            (
                "Incident",
                "incidentId",
                "incidentId",
                "Incident",
                "add_incident_affected_resources",
            )
        } else {
            (
                "Alert",
                "alertId",
                "alertId",
                "Alert",
                "add_alert_affected_resources",
            )
        };
        let parent_id = arg_uuid(args, parent_id_key)
            .ok_or_else(|| format!("{parent_id_key} (UUID) is required."))?;
        let raw_list = args
            .get("affectedResources")
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty())
            .ok_or_else(|| {
                "affectedResources is required: a non-empty array of { resourceType, resourceId }."
                    .to_string()
            })?;

        let parent_desc = pg_table(parent_table)?;
        let updatable_select = pg_select(&["_id"]);
        let updatable = service
            .find_one_updatable_by_id(parent_desc, parent_id, &updatable_select, &props)
            .await
            .map_err(|e| format_db_error(action, e))?;
        if updatable.is_none() {
            return Err(format!(
                "{parent_label} not found (or you do not have permission to edit it)."
            ));
        }

        let mut grouped: BTreeMap<&'static str, (&'static str, &'static str, Vec<Uuid>)> =
            BTreeMap::new();
        let mut linked_summary = Vec::new();
        let mut not_linked = Vec::new();

        for item in raw_list.iter().take(50) {
            let Some(obj) = item.as_object() else {
                not_linked.push("Skipped malformed affectedResources entry.".to_string());
                continue;
            };
            let raw_type = obj
                .get("resourceType")
                .or_else(|| obj.get("kind"))
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let raw_id = obj
                .get("resourceId")
                .or_else(|| obj.get("id"))
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let Some(spec) = affected_kind_spec(raw_type) else {
                not_linked.push(format!("Unsupported resourceType '{raw_type}'."));
                continue;
            };
            let Some(join_table) = (if is_incident {
                Some(spec.incident_join_table)
            } else {
                spec.alert_join_table
            }) else {
                not_linked.push(format!(
                    "Resource type '{raw_type}' cannot be linked on {parent_label}."
                ));
                continue;
            };
            let Ok(res_id) = Uuid::parse_str(raw_id) else {
                not_linked.push(format!("Invalid UUID '{raw_id}' for {raw_type}."));
                continue;
            };
            let res_row = service
                .find_one_by_id(
                    pg_table(spec.resource_table)?,
                    res_id,
                    Some(&pg_select(&["_id", "name"])),
                    &props,
                )
                .await
                .map_err(|e| format_db_error(action, e))?;
            let Some(res_row) = res_row else {
                not_linked.push(format!(
                    "{} '{res_id}' not found (or you do not have access to it).",
                    spec.resource_table
                ));
                continue;
            };
            let name = row_str(&res_row, "name").unwrap_or("").to_string();
            let entry = grouped.entry(spec.relation_prop).or_insert((
                join_table,
                spec.target_fk_col,
                Vec::new(),
            ));
            if !entry.2.contains(&res_id) {
                entry.2.push(res_id);
                linked_summary.push(json!({
                    "resourceType": spec.resource_table,
                    "resourceId": res_id.to_string(),
                    "name": name,
                }));
            }
        }

        if linked_summary.is_empty() {
            return Err(format!("Nothing was linked. {}", not_linked.join(" ")));
        }

        // Preserve any existing linked IDs in each touched M2M relation, then merge via PgService.
        let mut patch = Map::new();
        for (rel_prop, (join_table, target_fk_col, added_ids)) in grouped {
            let existing: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"SELECT "{target_fk_col}" FROM "{join_table}" WHERE "{parent_fk_col}" = $1"#
            )))
            .bind(parent_id)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| format!("{action} read existing links failed: {e}"))?;
            let mut merged: Vec<Uuid> = existing;
            for id in added_ids {
                if !merged.contains(&id) {
                    merged.push(id);
                }
            }
            patch.insert(
                rel_prop.to_string(),
                Value::Array(
                    merged
                        .into_iter()
                        .map(|id| Value::String(id.to_string()))
                        .collect(),
                ),
            );
        }

        let updated = service
            .update_one_by_id(parent_desc, parent_id, patch, None, &props)
            .await
            .map_err(|e| format_db_error(action, e))?;
        if updated == 0 {
            return Err(format!(
                "{parent_label} not found (or you do not have permission to edit it)."
            ));
        }
        Ok(json_outcome(
            json!({
                parent_id_key: parent_id.to_string(),
                "linked": linked_summary,
                "notLinked": not_linked,
            }),
            linked_summary.len(),
        ))
    }

    /// Starts an enabled `SecurityPlaybook` on an accessible `SecurityCase` through `PgService`.
    pub(super) async fn tool_run_security_playbook(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.require_writer()?;
        let case_id = arg_uuid(args, "securityCaseId")
            .ok_or_else(|| "securityCaseId (UUID) is required.".to_string())?;
        let playbook_id = arg_uuid(args, "securityPlaybookId")
            .ok_or_else(|| "securityPlaybookId (UUID) is required.".to_string())?;

        Self::require_accessible_record(
            &service,
            &props,
            "SecurityCase",
            case_id,
            &["_id", "title"],
            "Security case",
        )
        .await?;
        let playbook = Self::require_accessible_record(
            &service,
            &props,
            "SecurityPlaybook",
            playbook_id,
            &["_id", "name", "isEnabled", "steps"],
            "Security playbook",
        )
        .await?;
        if row_bool(&playbook, "isEnabled") != Some(true) {
            return Err("Playbook is turned off and cannot be run.".to_string());
        }

        let mut data = Map::new();
        data.insert(
            "projectId".to_string(),
            Value::String(self.caller.project_id.to_string()),
        );
        data.insert(
            "securityCaseId".to_string(),
            Value::String(case_id.to_string()),
        );
        data.insert(
            "securityPlaybookId".to_string(),
            Value::String(playbook_id.to_string()),
        );
        let created = service
            .create(pg_table("SecurityPlaybookRun")?, data, &props, Vec::new())
            .await
            .map_err(|e| format_db_error("run_security_playbook", e))?;
        let run_id = row_uuid(&created.record, "_id")
            .ok_or_else(|| "run_security_playbook did not return a run ID.".to_string())?;
        Ok(json_outcome(
            json!({
                "securityPlaybookRunId": run_id.to_string(),
                "securityCaseId": case_id.to_string(),
                "securityPlaybookId": playbook_id.to_string(),
                "playbookName": row_str(&playbook, "name").unwrap_or(""),
                "status": "Queued",
            }),
            1,
        ))
    }

    /// Creates a narrow `LogScrubRule` or `TraceScrubRule` for a telemetry `DataStoreFinding`
    /// through `PgService` and marks the finding scrubbed.
    pub(super) async fn tool_scrub_data_security_finding(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.require_writer()?;
        let finding_id = arg_uuid(args, "dataStoreFindingId")
            .ok_or_else(|| "dataStoreFindingId (UUID) is required.".to_string())?;

        let finding = Self::require_accessible_record(
            &service,
            &props,
            "DataStoreFinding",
            finding_id,
            &[
                "_id",
                "dataStoreId",
                "dataTypeId",
                "dataTypeName",
                "location",
                "locationKind",
                "isScrubbed",
            ],
            "Data Security finding",
        )
        .await?;
        let store_id = row_uuid(&finding, "dataStoreId")
            .ok_or_else(|| "Finding has no associated dataStoreId.".to_string())?;
        let store = Self::require_accessible_record(
            &service,
            &props,
            "DataStore",
            store_id,
            &["_id", "name", "kind", "serviceId"],
            "Data store",
        )
        .await?;

        let kind = row_str(&store, "kind").unwrap_or("").to_ascii_lowercase();
        let location = row_str(&finding, "location").unwrap_or("");
        let is_trace = kind.contains("trace")
            || kind.contains("span")
            || location.to_ascii_lowercase().starts_with("span.");
        let is_log = kind.contains("log")
            || kind.contains("telemetry")
            || location.to_ascii_lowercase().starts_with("log.")
            || location.to_ascii_lowercase().starts_with("attribute.");
        if !is_trace && !is_log {
            return Err(format!(
                "Scrub rules only apply to telemetry (logs or traces) findings; store \"{}\" has kind \"{}\".",
                row_str(&store, "name").unwrap_or(""),
                row_str(&store, "kind").unwrap_or("")
            ));
        }

        let rule_table = if is_trace {
            "TraceScrubRule"
        } else {
            "LogScrubRule"
        };
        let data_type_id = row_str(&finding, "dataTypeId").unwrap_or("custom");
        let data_type_name = row_str(&finding, "dataTypeName").unwrap_or(data_type_id);
        let pattern_type = map_data_type_to_scrub_pattern(data_type_id);
        let attr_key = location
            .strip_prefix("attribute.")
            .or_else(|| location.strip_prefix("attributes."))
            .or_else(|| location.strip_prefix("span.attribute."))
            .or_else(|| location.strip_prefix("log.attribute."))
            .unwrap_or(location);

        let mut rule_data = Map::new();
        rule_data.insert(
            "projectId".to_string(),
            Value::String(self.caller.project_id.to_string()),
        );
        rule_data.insert(
            "name".to_string(),
            Value::String(format!("Scrub {data_type_name} in {location}")),
        );
        rule_data.insert(
            "description".to_string(),
            Value::String(format!(
                "Created from Data Security finding {finding_id} on store {}.",
                row_str(&store, "name").unwrap_or("")
            )),
        );
        rule_data.insert(
            "patternType".to_string(),
            Value::String(pattern_type.to_string()),
        );
        rule_data.insert("scrubAction".to_string(), Value::String("mask".to_string()));
        rule_data.insert(
            "fieldsToScrub".to_string(),
            Value::String(if is_trace { "attributes" } else { "both" }.to_string()),
        );
        if !attr_key.is_empty() {
            rule_data.insert("attributeKeys".to_string(), json!([attr_key]));
        }
        rule_data.insert("isEnabled".to_string(), Value::Bool(true));
        if let Some(svc_id) = row_uuid(&store, "serviceId") {
            rule_data.insert("serviceId".to_string(), Value::String(svc_id.to_string()));
        }

        let created = service
            .create(pg_table(rule_table)?, rule_data, &props, Vec::new())
            .await
            .map_err(|e| format_db_error("scrub_data_security_finding", e))?;
        let rule_id = row_uuid(&created.record, "_id")
            .ok_or_else(|| "scrub_data_security_finding did not return a rule ID.".to_string())?;

        // Mark finding scrubbed as root (server-owned column) after caller's rule create succeeded.
        let mut root_props = InteractionProps::root();
        root_props.tenant_id = Some(self.caller.project_id.to_string());
        let mut mark_patch = Map::new();
        mark_patch.insert("isScrubbed".to_string(), Value::Bool(true));
        service
            .update_one_by_id(
                pg_table("DataStoreFinding")?,
                finding_id,
                mark_patch,
                None,
                &root_props,
            )
            .await
            .map_err(|e| format_db_error("scrub_data_security_finding", e))?;

        Ok(json_outcome(
            json!({
                "scrubRuleTable": rule_table,
                "scrubRuleId": rule_id.to_string(),
                "dataStoreFindingId": finding_id.to_string(),
                "patternType": pattern_type,
                "isScrubbed": true,
            }),
            1,
        ))
    }

    /// Confirms or suppresses a `DataStoreFinding` (and optionally similar findings) through `PgService`.
    pub(super) async fn tool_judge_data_security_finding(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.require_writer()?;
        let finding_id = arg_uuid(args, "dataStoreFindingId")
            .ok_or_else(|| "dataStoreFindingId (UUID) is required.".to_string())?;
        let raw_decision = arg_str(args, "decision")
            .ok_or_else(|| "decision is required ('confirm' or 'not-sensitive').".to_string())?;
        let normalized_decision: String =
            raw_decision.to_ascii_lowercase().replace([' ', '_'], "-");
        let is_confirm = match normalized_decision.as_str() {
            "confirm" | "confirmed" | "sensitive" => true,
            "not-sensitive" | "suppress" | "suppressed" | "false-positive" => false,
            other => {
                return Err(format!(
                    "Invalid decision '{other}'. Expected 'confirm' or 'not-sensitive'."
                ));
            }
        };
        let reason = clean_reason(arg_str(args, "reason"));
        if !is_confirm && reason.is_empty() {
            return Err("reason is required when marking a finding as not-sensitive.".to_string());
        }
        let also_similar = args
            .get("alsoSimilar")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let finding = Self::require_accessible_record(
            &service,
            &props,
            "DataStoreFinding",
            finding_id,
            &["_id", "dataTypeId", "location"],
            "Data Security finding",
        )
        .await?;

        let mut patch = Map::new();
        patch.insert("isConfirmed".to_string(), Value::Bool(is_confirm));
        patch.insert("isSuppressed".to_string(), Value::Bool(!is_confirm));
        if !is_confirm {
            patch.insert("suppressedReason".to_string(), Value::String(reason));
        }

        let table = pg_table("DataStoreFinding")?;
        let updated = service
            .update_one_by_id(table, finding_id, patch.clone(), None, &props)
            .await
            .map_err(|e| format_db_error("judge_data_security_finding", e))?;
        if updated == 0 {
            return Err(
                "Data Security finding not found (or you do not have permission to edit it)."
                    .to_string(),
            );
        }

        let mut similar_updated = 0_usize;
        if also_similar {
            if let (Some(dt), Some(loc)) = (
                row_str(&finding, "dataTypeId"),
                row_str(&finding, "location"),
            ) {
                let mut query = Map::new();
                query.insert(
                    "projectId".to_string(),
                    Value::String(self.caller.project_id.to_string()),
                );
                query.insert("dataTypeId".to_string(), Value::String(dt.to_string()));
                query.insert("location".to_string(), Value::String(loc.to_string()));
                let peers = service
                    .find_by(
                        table,
                        query,
                        Some(&pg_select(&["_id"])),
                        None,
                        0,
                        100,
                        &props,
                        false,
                    )
                    .await
                    .map_err(|e| format_db_error("judge_data_security_finding", e))?;
                for peer in peers.rows {
                    if let Some(peer_id) = row_uuid(&peer, "_id") {
                        if peer_id != finding_id
                            && service
                                .update_one_by_id(table, peer_id, patch.clone(), None, &props)
                                .await
                                .unwrap_or(0)
                                > 0
                        {
                            similar_updated += 1;
                        }
                    }
                }
            }
        }

        Ok(json_outcome(
            json!({
                "dataStoreFindingId": finding_id.to_string(),
                "decision": if is_confirm { "confirm" } else { "not-sensitive" },
                "similarUpdated": similar_updated,
            }),
            1 + similar_updated,
        ))
    }

    /// Resolves project members (via `TeamMember` + `User`) and teams (`Team`) by UUID, email, or name.
    pub(super) async fn resolve_project_people_and_teams(
        &self,
        service: &PgService,
        props: &InteractionProps,
        names: &[String],
    ) -> Result<(Vec<(Uuid, String)>, Vec<(Uuid, String)>, Vec<String>), String> {
        if names.is_empty() {
            return Ok((Vec::new(), Vec::new(), Vec::new()));
        }
        let mut team_query = Map::new();
        team_query.insert(
            "projectId".to_string(),
            Value::String(self.caller.project_id.to_string()),
        );
        let teams = service
            .find_by(
                pg_table("Team")?,
                team_query,
                Some(&pg_select(&["_id", "name"])),
                None,
                0,
                500,
                props,
                false,
            )
            .await
            .map_err(|e| format_db_error("Team lookup", e))?
            .rows;

        // Read project members scoped strictly to caller.project_id.
        let members: Vec<(Uuid, Option<String>, String)> = sqlx::query_as(
            r#"SELECT DISTINCT u."_id", u."name", u."email"
               FROM "TeamMember" tm
               INNER JOIN "User" u ON u."_id" = tm."userId" AND u."deletedAt" IS NULL
               WHERE tm."projectId" = $1 AND tm."deletedAt" IS NULL AND tm."hasAcceptedInvitation" = TRUE"#,
        )
        .bind(self.caller.project_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("project member lookup failed: {e}"))?;

        let mut matched_users = Vec::new();
        let mut matched_teams = Vec::new();
        let mut not_found = Vec::new();
        let mut seen_u = HashSet::new();
        let mut seen_t = HashSet::new();

        for raw in names {
            let needle = raw.trim();
            if needle.is_empty() {
                continue;
            }
            if let Some((uid, uname, email)) = members.iter().find(|(uid, uname, email)| {
                uid.to_string().eq_ignore_ascii_case(needle)
                    || email.eq_ignore_ascii_case(needle)
                    || uname
                        .as_deref()
                        .is_some_and(|n| n.trim().eq_ignore_ascii_case(needle))
            }) {
                if seen_u.insert(*uid) {
                    matched_users.push((*uid, uname.clone().unwrap_or_else(|| email.clone())));
                }
                continue;
            }
            if let Some(team_row) = teams.iter().find(|r| {
                row_uuid(r, "_id").is_some_and(|id| id.to_string().eq_ignore_ascii_case(needle))
                    || row_str(r, "name").is_some_and(|n| n.trim().eq_ignore_ascii_case(needle))
            }) {
                if let Some(tid) = row_uuid(team_row, "_id") {
                    if seen_t.insert(tid) {
                        matched_teams
                            .push((tid, row_str(team_row, "name").unwrap_or(needle).to_string()));
                    }
                    continue;
                }
            }
            not_found.push(needle.to_string());
        }
        Ok((matched_users, matched_teams, not_found))
    }

    /// Changes a `DataSecurityIssue` (accept-risk, not-an-issue, reopen, assign, unassign)
    /// through `PgService` under caller's `InteractionProps`.
    pub(super) async fn tool_change_data_security_issue(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.require_writer()?;
        let issue_id = arg_uuid(args, "dataSecurityIssueId")
            .ok_or_else(|| "dataSecurityIssueId (UUID) is required.".to_string())?;
        let raw_change = arg_str(args, "change").ok_or_else(|| {
            "change is required ('accept-risk', 'not-an-issue', 'reopen', 'assign', 'unassign')."
                .to_string()
        })?;
        let change = raw_change.to_ascii_lowercase().replace([' ', '_'], "-");

        Self::require_accessible_record(
            &service,
            &props,
            "DataSecurityIssue",
            issue_id,
            &["_id", "title", "status"],
            "Data Security issue",
        )
        .await?;

        let reason = clean_reason(arg_str(args, "reason"));
        let mut patch = Map::new();
        match change.as_str() {
            "accept-risk" => {
                let until = parse_accepted_until(arg_str(args, "acceptedUntil"), Utc::now())?;
                patch.insert("status".to_string(), Value::String("Accepted".to_string()));
                patch.insert(
                    "acceptedUntil".to_string(),
                    Value::String(until.to_rfc3339_opts(SecondsFormat::Millis, true)),
                );
                if !reason.is_empty() {
                    patch.insert("acceptedReason".to_string(), Value::String(reason));
                }
            }
            "not-an-issue" => {
                patch.insert(
                    "status".to_string(),
                    Value::String("Not an issue".to_string()),
                );
                if !reason.is_empty() {
                    patch.insert("notAnIssueReason".to_string(), Value::String(reason));
                }
            }
            "reopen" => {
                patch.insert("status".to_string(), Value::String("Open".to_string()));
                patch.insert("acceptedUntil".to_string(), Value::Null);
                patch.insert("acceptedReason".to_string(), Value::Null);
                patch.insert("notAnIssueReason".to_string(), Value::Null);
            }
            "assign" => {
                let assignee = arg_str(args, "assignee").ok_or_else(|| {
                    "assignee (user or team name, email, or UUID) is required for assign."
                        .to_string()
                })?;
                let (users, teams, _) = self
                    .resolve_project_people_and_teams(&service, &props, &[assignee.to_string()])
                    .await?;
                if let Some((uid, _)) = users.first() {
                    patch.insert(
                        "assignedToUserId".to_string(),
                        Value::String(uid.to_string()),
                    );
                    patch.insert("assignedToTeamId".to_string(), Value::Null);
                } else if let Some((tid, _)) = teams.first() {
                    patch.insert(
                        "assignedToTeamId".to_string(),
                        Value::String(tid.to_string()),
                    );
                    patch.insert("assignedToUserId".to_string(), Value::Null);
                } else {
                    return Err(format!(
                        "No project member or team matching \"{assignee}\" was found."
                    ));
                }
            }
            "unassign" => {
                patch.insert("assignedToUserId".to_string(), Value::Null);
                patch.insert("assignedToTeamId".to_string(), Value::Null);
            }
            other => {
                return Err(format!(
                    "Invalid change '{other}'. Expected 'accept-risk', 'not-an-issue', 'reopen', 'assign', or 'unassign'."
                ));
            }
        }

        let updated = service
            .update_one_by_id(
                pg_table("DataSecurityIssue")?,
                issue_id,
                patch,
                None,
                &props,
            )
            .await
            .map_err(|e| format_db_error("change_data_security_issue", e))?;
        if updated == 0 {
            return Err(
                "Data Security issue not found (or you do not have permission to edit it)."
                    .to_string(),
            );
        }
        Ok(json_outcome(
            json!({
                "dataSecurityIssueId": issue_id.to_string(),
                "change": change,
            }),
            1,
        ))
    }

    /// Adds or removes user/team owners on a `DataStore` through `PgService`.
    pub(super) async fn tool_set_data_store_owners(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.require_writer()?;
        let store_id = arg_uuid(args, "dataStoreId")
            .ok_or_else(|| "dataStoreId (UUID) is required.".to_string())?;
        let add_names = string_array_arg(args, "add", MAX_OWNER_CHANGES);
        let remove_names = string_array_arg(args, "remove", MAX_OWNER_CHANGES);
        if add_names.is_empty() && remove_names.is_empty() {
            return Err("Pass at least one name in add or remove.".to_string());
        }

        Self::require_accessible_record(
            &service,
            &props,
            "DataStore",
            store_id,
            &["_id", "name"],
            "Data store",
        )
        .await?;

        let (add_users, add_teams, mut not_found) = self
            .resolve_project_people_and_teams(&service, &props, &add_names)
            .await?;
        let (rm_users, rm_teams, rm_not_found) = self
            .resolve_project_people_and_teams(&service, &props, &remove_names)
            .await?;
        not_found.extend(rm_not_found);

        let user_owner_table = pg_table("DataStoreOwnerUser")?;
        let team_owner_table = pg_table("DataStoreOwnerTeam")?;
        let mut owner_query = Map::new();
        owner_query.insert(
            "projectId".to_string(),
            Value::String(self.caller.project_id.to_string()),
        );
        owner_query.insert(
            "dataStoreId".to_string(),
            Value::String(store_id.to_string()),
        );

        let existing_users = service
            .find_by(
                user_owner_table,
                owner_query.clone(),
                Some(&pg_select(&["_id", "userId"])),
                None,
                0,
                200,
                &props,
                false,
            )
            .await
            .map_err(|e| format_db_error("set_data_store_owners", e))?
            .rows;
        let existing_teams = service
            .find_by(
                team_owner_table,
                owner_query,
                Some(&pg_select(&["_id", "teamId"])),
                None,
                0,
                200,
                &props,
                false,
            )
            .await
            .map_err(|e| format_db_error("set_data_store_owners", e))?
            .rows;

        let mut added = Vec::new();
        let mut removed = Vec::new();
        for (uid, label) in add_users {
            if !existing_users
                .iter()
                .any(|r| row_uuid(r, "userId") == Some(uid))
            {
                let mut row = Map::new();
                row.insert(
                    "projectId".to_string(),
                    Value::String(self.caller.project_id.to_string()),
                );
                row.insert(
                    "dataStoreId".to_string(),
                    Value::String(store_id.to_string()),
                );
                row.insert("userId".to_string(), Value::String(uid.to_string()));
                service
                    .create(user_owner_table, row, &props, Vec::new())
                    .await
                    .map_err(|e| format_db_error("set_data_store_owners", e))?;
                added.push(label);
            }
        }
        for (tid, label) in add_teams {
            if !existing_teams
                .iter()
                .any(|r| row_uuid(r, "teamId") == Some(tid))
            {
                let mut row = Map::new();
                row.insert(
                    "projectId".to_string(),
                    Value::String(self.caller.project_id.to_string()),
                );
                row.insert(
                    "dataStoreId".to_string(),
                    Value::String(store_id.to_string()),
                );
                row.insert("teamId".to_string(), Value::String(tid.to_string()));
                service
                    .create(team_owner_table, row, &props, Vec::new())
                    .await
                    .map_err(|e| format_db_error("set_data_store_owners", e))?;
                added.push(label);
            }
        }
        for (uid, label) in rm_users {
            if let Some(row_id) = existing_users
                .iter()
                .find(|r| row_uuid(r, "userId") == Some(uid))
                .and_then(|r| row_uuid(r, "_id"))
            {
                service
                    .delete_one_by_id(user_owner_table, row_id, false, &props)
                    .await
                    .map_err(|e| format_db_error("set_data_store_owners", e))?;
                removed.push(label);
            }
        }
        for (tid, label) in rm_teams {
            if let Some(row_id) = existing_teams
                .iter()
                .find(|r| row_uuid(r, "teamId") == Some(tid))
                .and_then(|r| row_uuid(r, "_id"))
            {
                service
                    .delete_one_by_id(team_owner_table, row_id, false, &props)
                    .await
                    .map_err(|e| format_db_error("set_data_store_owners", e))?;
                removed.push(label);
            }
        }

        if added.is_empty() && removed.is_empty() && !not_found.is_empty() {
            return Err(format!(
                "Could not find matching project members or teams: {}.",
                not_found.join(", ")
            ));
        }
        Ok(json_outcome(
            json!({
                "dataStoreId": store_id.to_string(),
                "added": added,
                "removed": removed,
                "notFound": not_found,
            }),
            added.len() + removed.len(),
        ))
    }

    /// Saves a Data Security residency, owner, or label rule through `PgService`.
    pub(super) async fn tool_save_data_security_rule(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.require_writer()?;
        let kind = arg_str(args, "kind")
            .ok_or_else(|| "kind is required ('residency', 'owner', or 'label').".to_string())?
            .to_ascii_lowercase();
        let name = arg_str(args, "name").ok_or_else(|| "name is required.".to_string())?;
        let description = arg_str(args, "description").unwrap_or("");

        match kind.as_str() {
            "residency" => {
                let allowed_regions = string_array_arg(args, "allowedRegions", 50);
                if allowed_regions.is_empty() {
                    return Err(
                        "allowedRegions is required for a residency rule (e.g. ['eu-west-1'])."
                            .to_string(),
                    );
                }
                let data_categories = string_array_arg(args, "dataCategories", 50);
                let subject_countries = string_array_arg(args, "subjectCountries", 50);
                let mut data = Map::new();
                data.insert(
                    "projectId".to_string(),
                    Value::String(self.caller.project_id.to_string()),
                );
                data.insert("name".to_string(), Value::String(name.to_string()));
                data.insert(
                    "description".to_string(),
                    Value::String(description.to_string()),
                );
                data.insert("allowedRegions".to_string(), json!(allowed_regions));
                if !data_categories.is_empty() {
                    data.insert("dataCategories".to_string(), json!(data_categories));
                }
                if !subject_countries.is_empty() {
                    data.insert("subjectCountries".to_string(), json!(subject_countries));
                }
                data.insert("isEnabled".to_string(), Value::Bool(true));
                let created = service
                    .create(
                        pg_table("DataSecurityResidencyRule")?,
                        data,
                        &props,
                        Vec::new(),
                    )
                    .await
                    .map_err(|e| format_db_error("save_data_security_rule", e))?;
                let rule_id = row_uuid(&created.record, "_id").ok_or_else(|| {
                    "save_data_security_rule did not return a rule ID.".to_string()
                })?;
                Ok(json_outcome(
                    json!({
                        "ruleId": rule_id.to_string(),
                        "kind": "residency",
                        "name": name,
                    }),
                    1,
                ))
            }
            "owner" => {
                validate_optional_regex("nameRegexPattern", arg_str(args, "nameRegexPattern"))?;
                validate_optional_regex(
                    "descriptionRegexPattern",
                    arg_str(args, "descriptionRegexPattern"),
                )?;
                let owner_names = string_array_arg(args, "owners", 20);
                let (users, teams, not_found) = self
                    .resolve_project_people_and_teams(&service, &props, &owner_names)
                    .await?;
                if users.is_empty() && teams.is_empty() {
                    return Err(format!(
                        "An owner rule needs at least one valid project member or team in owners.{}",
                        if not_found.is_empty() {
                            String::new()
                        } else {
                            format!(" Not found: {}.", not_found.join(", "))
                        }
                    ));
                }
                let match_label_ids = self
                    .resolve_label_ids(&service, &props, &string_array_arg(args, "matchLabels", 20))
                    .await?;
                let mut data = Map::new();
                data.insert(
                    "projectId".to_string(),
                    Value::String(self.caller.project_id.to_string()),
                );
                data.insert("name".to_string(), Value::String(name.to_string()));
                data.insert(
                    "description".to_string(),
                    Value::String(description.to_string()),
                );
                if let Some(p) = arg_str(args, "nameRegexPattern") {
                    data.insert("nameRegexPattern".to_string(), Value::String(p.to_string()));
                }
                if let Some(p) = arg_str(args, "descriptionRegexPattern") {
                    data.insert(
                        "descriptionRegexPattern".to_string(),
                        Value::String(p.to_string()),
                    );
                }
                if let Some(p) = arg_str(args, "cloudTagPattern") {
                    data.insert("cloudTagPattern".to_string(), Value::String(p.to_string()));
                }
                if !match_label_ids.0.is_empty() {
                    data.insert(
                        "matchLabels".to_string(),
                        json!(match_label_ids
                            .0
                            .iter()
                            .map(Uuid::to_string)
                            .collect::<Vec<_>>()),
                    );
                }
                if !users.is_empty() {
                    data.insert(
                        "ownerUsers".to_string(),
                        json!(users
                            .iter()
                            .map(|(id, _)| id.to_string())
                            .collect::<Vec<_>>()),
                    );
                }
                if !teams.is_empty() {
                    data.insert(
                        "ownerTeams".to_string(),
                        json!(teams
                            .iter()
                            .map(|(id, _)| id.to_string())
                            .collect::<Vec<_>>()),
                    );
                }
                data.insert("isEnabled".to_string(), Value::Bool(true));
                let created = service
                    .create(pg_table("DataStoreOwnerRule")?, data, &props, Vec::new())
                    .await
                    .map_err(|e| format_db_error("save_data_security_rule", e))?;
                let rule_id = row_uuid(&created.record, "_id").ok_or_else(|| {
                    "save_data_security_rule did not return a rule ID.".to_string()
                })?;
                Ok(json_outcome(
                    json!({
                        "ruleId": rule_id.to_string(),
                        "kind": "owner",
                        "name": name,
                    }),
                    1,
                ))
            }
            "label" => {
                validate_optional_regex("nameRegexPattern", arg_str(args, "nameRegexPattern"))?;
                validate_optional_regex(
                    "descriptionRegexPattern",
                    arg_str(args, "descriptionRegexPattern"),
                )?;
                let labels_to_add_names = string_array_arg(args, "labelsToAdd", 20);
                let (add_ids, not_found) = self
                    .resolve_label_ids(&service, &props, &labels_to_add_names)
                    .await?;
                if add_ids.is_empty() {
                    return Err(format!(
                        "A label rule needs at least one existing project label in labelsToAdd.{}",
                        if not_found.is_empty() {
                            String::new()
                        } else {
                            format!(" Not found: {}.", not_found.join(", "))
                        }
                    ));
                }
                let (match_ids, _) = self
                    .resolve_label_ids(&service, &props, &string_array_arg(args, "matchLabels", 20))
                    .await?;
                let mut data = Map::new();
                data.insert(
                    "projectId".to_string(),
                    Value::String(self.caller.project_id.to_string()),
                );
                data.insert("name".to_string(), Value::String(name.to_string()));
                data.insert(
                    "description".to_string(),
                    Value::String(description.to_string()),
                );
                if let Some(p) = arg_str(args, "nameRegexPattern") {
                    data.insert("nameRegexPattern".to_string(), Value::String(p.to_string()));
                }
                if let Some(p) = arg_str(args, "descriptionRegexPattern") {
                    data.insert(
                        "descriptionRegexPattern".to_string(),
                        Value::String(p.to_string()),
                    );
                }
                if let Some(p) = arg_str(args, "cloudTagPattern") {
                    data.insert("cloudTagPattern".to_string(), Value::String(p.to_string()));
                }
                data.insert(
                    "labelsToAdd".to_string(),
                    json!(add_ids.iter().map(Uuid::to_string).collect::<Vec<_>>()),
                );
                if !match_ids.is_empty() {
                    data.insert(
                        "matchLabels".to_string(),
                        json!(match_ids.iter().map(Uuid::to_string).collect::<Vec<_>>()),
                    );
                }
                data.insert("isEnabled".to_string(), Value::Bool(true));
                let created = service
                    .create(pg_table("DataStoreLabelRule")?, data, &props, Vec::new())
                    .await
                    .map_err(|e| format_db_error("save_data_security_rule", e))?;
                let rule_id = row_uuid(&created.record, "_id").ok_or_else(|| {
                    "save_data_security_rule did not return a rule ID.".to_string()
                })?;
                Ok(json_outcome(
                    json!({
                        "ruleId": rule_id.to_string(),
                        "kind": "label",
                        "name": name,
                    }),
                    1,
                ))
            }
            other => Err(format!(
                "Invalid kind '{other}'. Expected 'residency', 'owner', or 'label'."
            )),
        }
    }

    pub(super) async fn resolve_label_ids(
        &self,
        service: &PgService,
        props: &InteractionProps,
        names: &[String],
    ) -> Result<(Vec<Uuid>, Vec<String>), String> {
        if names.is_empty() {
            return Ok((Vec::new(), Vec::new()));
        }
        let mut query = Map::new();
        query.insert(
            "projectId".to_string(),
            Value::String(self.caller.project_id.to_string()),
        );
        let rows = service
            .find_by(
                pg_table("Label")?,
                query,
                Some(&pg_select(&["_id", "name"])),
                None,
                0,
                500,
                props,
                false,
            )
            .await
            .map_err(|e| format_db_error("Label lookup", e))?
            .rows;
        let mut found = Vec::new();
        let mut not_found = Vec::new();
        for name in names {
            let trimmed = name.trim();
            if let Some(id) = rows
                .iter()
                .find(|r| {
                    row_uuid(r, "_id").is_some_and(|u| u.to_string().eq_ignore_ascii_case(trimmed))
                        || row_str(r, "name")
                            .is_some_and(|n| n.trim().eq_ignore_ascii_case(trimmed))
                })
                .and_then(|r| row_uuid(r, "_id"))
            {
                if !found.contains(&id) {
                    found.push(id);
                }
            } else {
                not_found.push(trimmed.to_string());
            }
        }
        Ok((found, not_found))
    }

    /// Executes a cloud remediation response on a `DataStore` after checking `DataStore` update
    /// RBAC, action validity, and cloud connection readiness.
    pub(super) async fn tool_respond_on_data_store(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.require_writer()?;
        let store_id = arg_uuid(args, "dataStoreId")
            .ok_or_else(|| "dataStoreId (UUID) is required.".to_string())?;
        let raw_action =
            arg_str(args, "action").ok_or_else(|| "action is required.".to_string())?;
        let action_norm = raw_action.to_ascii_lowercase().replace([' ', '_'], "-");
        if !VALID_RESPONSE_ACTIONS.contains(&action_norm.as_str()) {
            return Err(format!(
                "Unsupported Data Security response action '{raw_action}'. Supported actions: {}.",
                RESPONSE_ACTION_NAMES.join(", ")
            ));
        }
        let issue_id = opt_arg_uuid(args, "dataSecurityIssueId")?;
        let store_select =
            pg_select(&["_id", "name", "kind", "cloudConnectionId", "cloudAccountId"]);
        let store = service
            .find_one_updatable_by_id(pg_table("DataStore")?, store_id, &store_select, &props)
            .await
            .map_err(|e| format_db_error("respond_on_data_store", e))?
            .ok_or_else(|| {
                "Data store not found (or you do not have permission to edit it).".to_string()
            })?;
        if let Some(iid) = issue_id {
            let issue = Self::require_accessible_record(
                &service,
                &props,
                "DataSecurityIssue",
                iid,
                &["_id", "dataStoreId"],
                "Data Security issue",
            )
            .await?;
            // Another store's timeline would claim a change it did not see.
            if row_uuid(&issue, "dataStoreId") != Some(store_id) {
                return Err(
                    "That Data Security issue is not one of this store's: pass one of its own, or none."
                        .to_string(),
                );
            }
        }
        let cloud_conn = row_uuid(&store, "cloudConnectionId");
        let cloud_acct = row_uuid(&store, "cloudAccountId");
        let store_name = row_str(&store, "name").unwrap_or("").to_string();
        if cloud_conn.is_none() && cloud_acct.is_none() {
            return Err(format!(
                "Data store \"{store_name}\" has no connected cloud account or connection, so '{action_norm}' cannot be executed from OneUptime."
            ));
        }
        let backend = self
            .data_store_responder
            .clone()
            .or_else(installed_data_store_response_backend)
            .ok_or_else(|| {
                format!(
                    "Cannot execute '{action_norm}' on \"{store_name}\": no cloud response backend is wired on this server."
                )
            })?;
        let acting_user_id = props
            .user_id
            .clone()
            .or_else(|| self.caller.user_id.map(|uid| uid.to_string()));
        let res = backend
            .execute_response(DataStoreResponseRequest {
                project_id: self.caller.project_id,
                data_store_id: store_id,
                data_store_name: store_name.clone(),
                data_store_kind: row_str(&store, "kind").unwrap_or("").to_string(),
                action: action_norm,
                user_id: acting_user_id,
                data_security_issue_id: issue_id,
                cloud_connection_id: cloud_conn,
                cloud_account_id: cloud_acct,
            })
            .await?;
        Ok(json_outcome(
            json!({
                "dataStoreId": store_id.to_string(),
                "action": res.action,
                "summary": res.summary,
                "undoInstructions": res.undo_instructions,
            }),
            1,
        ))
    }

    /// Approves or dismisses a pending `DataSecurityAiProposal` by delegating to the wired
    /// [`DataSecurityProposalBackend`] (`ou_domain_platform::data_security::ai::proposal_actions`)
    /// under the caller's `InteractionProps`, enforcing two-person approval and executing
    /// `apply_approved_action` (`A4-T8-02`).
    pub(super) async fn tool_decide_data_security_proposal(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, mut props) = self.require_writer()?;
        props.tenant_id = Some(self.caller.project_id.to_string());
        let proposal_id = arg_uuid(args, "dataSecurityAiProposalId")
            .ok_or_else(|| "dataSecurityAiProposalId (UUID) is required.".to_string())?;
        let raw_decision = arg_str(args, "decision")
            .ok_or_else(|| "decision is required ('approve' or 'dismiss').".to_string())?;
        let approve = match raw_decision.to_ascii_lowercase().as_str() {
            "approve" | "approved" => true,
            "dismiss" | "dismissed" => false,
            other => {
                return Err(format!(
                    "Invalid decision '{other}'. Expected 'approve' or 'dismiss'."
                ));
            }
        };

        let proposal = Self::require_accessible_record(
            &service,
            &props,
            "DataSecurityAiProposal",
            proposal_id,
            &["_id", "kind", "status", "title", "planFingerprint"],
            "Data Security AI proposal",
        )
        .await?;

        let status = row_str(&proposal, "status").unwrap_or("");
        if status != "Proposed" {
            return Err(format!(
                "Proposal cannot be decided because its status is '{status}' (expected 'Proposed')."
            ));
        }
        let kind = row_str(&proposal, "kind").unwrap_or("");
        if approve && kind == "AddDataType" {
            return Err(
                "A data type is added on its form in Data Security > Settings > Data Types, never here. You may dismiss it instead."
                    .to_string(),
            );
        }
        if let Some(expected_fp) = arg_str(args, "expectedPlanFingerprint") {
            let stored_fp = row_str(&proposal, "planFingerprint").unwrap_or("");
            if !stored_fp.is_empty() && stored_fp != expected_fp {
                return Err(
                    "This proposal's plan changed since it was shown; reload proposals and review again before deciding."
                        .to_string(),
                );
            }
        }

        let backend = self
            .data_security_proposal_backend
            .clone()
            .or_else(installed_data_security_proposal_backend)
            .ok_or_else(|| {
                "Cannot decide Data Security AI proposal: no Data Security proposal execution backend is wired on this server."
                    .to_string()
            })?;

        let result = if approve {
            backend
                .approve_proposal(ApproveDataSecurityProposalRequest {
                    project_id: self.caller.project_id,
                    proposal_id,
                    expected_plan_fingerprint: arg_str(args, "expectedPlanFingerprint")
                        .map(str::to_string),
                    props,
                })
                .await?
        } else {
            let reason = clean_reason(arg_str(args, "reason"));
            let final_reason = if reason.is_empty() && kind == "AddDataType" {
                "Not a data type.".to_string()
            } else if reason.is_empty() {
                return Err(
                    "Say why you are dismissing this proposal, so OneUptime AI and your team know."
                        .to_string(),
                );
            } else {
                reason
            };
            backend
                .dismiss_proposal(DismissDataSecurityProposalRequest {
                    project_id: self.caller.project_id,
                    proposal_id,
                    reason: final_reason,
                    props,
                })
                .await?
        };

        Ok(json_outcome(
            json!({
                "dataSecurityAiProposalId": result.proposal_id.to_string(),
                "decision": if approve { "approved" } else { "dismissed" },
                "status": result.status,
                "waitsForSecondApproval": result.waits_for_second_approval,
                "title": row_str(&proposal, "title").unwrap_or(""),
            }),
            1,
        ))
    }
}

#[cfg(test)]
mod tests {
    use ou_db_pg::{
        InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
        UserTenantAccessPermission,
    };

    use super::*;

    #[derive(Debug)]
    struct StubProposalBackend;

    #[async_trait]
    impl DataSecurityProposalBackend for StubProposalBackend {
        async fn approve_proposal(
            &self,
            request: ApproveDataSecurityProposalRequest,
        ) -> Result<DataSecurityProposalDecisionResult, String> {
            Ok(DataSecurityProposalDecisionResult {
                proposal_id: request.proposal_id,
                status: "Applied".to_string(),
                waits_for_second_approval: false,
            })
        }

        async fn dismiss_proposal(
            &self,
            request: DismissDataSecurityProposalRequest,
        ) -> Result<DataSecurityProposalDecisionResult, String> {
            Ok(DataSecurityProposalDecisionResult {
                proposal_id: request.proposal_id,
                status: "Dismissed".to_string(),
                waits_for_second_approval: false,
            })
        }
    }

    #[test]
    fn affected_kind_spec_maps_all_17_resource_kinds_and_rejects_unknown() {
        let expected: &[(&str, &str, &str, Option<&str>, &str)] = &[
            ("Host", "Host", "IncidentHost", Some("AlertHost"), "hostId"),
            (
                "Service",
                "Service",
                "IncidentService",
                Some("AlertService"),
                "serviceId",
            ),
            (
                "TelemetryService",
                "Service",
                "IncidentService",
                Some("AlertService"),
                "serviceId",
            ),
            ("Monitor", "Monitor", "IncidentMonitor", None, "monitorId"),
            (
                "KubernetesCluster",
                "KubernetesCluster",
                "IncidentKubernetesCluster",
                Some("AlertKubernetesCluster"),
                "kubernetesClusterId",
            ),
            (
                "DockerHost",
                "DockerHost",
                "IncidentDockerHost",
                Some("AlertDockerHost"),
                "dockerHostId",
            ),
            (
                "PodmanHost",
                "PodmanHost",
                "IncidentPodmanHost",
                Some("AlertPodmanHost"),
                "podmanHostId",
            ),
            (
                "DockerSwarmCluster",
                "DockerSwarmCluster",
                "IncidentDockerSwarmCluster",
                Some("AlertDockerSwarmCluster"),
                "dockerSwarmClusterId",
            ),
            (
                "ProxmoxCluster",
                "ProxmoxCluster",
                "IncidentProxmoxCluster",
                Some("AlertProxmoxCluster"),
                "proxmoxClusterId",
            ),
            (
                "OpenStackCloud",
                "OpenStackCloud",
                "IncidentOpenStackCloud",
                Some("AlertOpenStackCloud"),
                "openStackCloudId",
            ),
            (
                "VMwareVCenter",
                "VMwareVCenter",
                "IncidentVMwareVCenter",
                Some("AlertVMwareVCenter"),
                "vmwareVCenterId",
            ),
            (
                "XcpNgPool",
                "XcpNgPool",
                "IncidentXcpNgPool",
                Some("AlertXcpNgPool"),
                "xcpNgPoolId",
            ),
            (
                "CephCluster",
                "CephCluster",
                "IncidentCephCluster",
                Some("AlertCephCluster"),
                "cephClusterId",
            ),
            (
                "StorageArray",
                "StorageArray",
                "IncidentStorageArray",
                Some("AlertStorageArray"),
                "storageArrayId",
            ),
            (
                "IoTFleet",
                "IoTFleet",
                "IncidentIoTFleet",
                Some("AlertIoTFleet"),
                "iotFleetId",
            ),
            (
                "DatabaseServer",
                "DatabaseServer",
                "IncidentDatabaseServer",
                Some("AlertDatabaseServer"),
                "databaseServerId",
            ),
            (
                "CloudResource",
                "CloudResource",
                "IncidentCloudResource",
                Some("AlertCloudResource"),
                "cloudResourceId",
            ),
            (
                "NetworkDevice",
                "NetworkDevice",
                "IncidentNetworkDevice",
                Some("AlertNetworkDevice"),
                "networkDeviceId",
            ),
        ];
        for &(raw, table, inc_join, alert_join, fk) in expected {
            let spec = affected_kind_spec(raw);
            assert!(spec.is_some(), "missing spec for {raw}");
            if let Some(s) = spec {
                assert_eq!(s.resource_table, table);
                assert_eq!(s.incident_join_table, inc_join);
                assert_eq!(s.alert_join_table, alert_join);
                assert_eq!(s.target_fk_col, fk);
                assert!(!s.relation_prop.is_empty());
            }
        }
        assert!(affected_kind_spec("kubernetes-cluster").is_some());
        assert!(affected_kind_spec("UnknownWidget").is_none());
    }

    #[test]
    fn scrub_patterns_dates_and_helpers_cover_edges() {
        assert_eq!(map_data_type_to_scrub_pattern("EmailAddress"), "email");
        assert_eq!(
            map_data_type_to_scrub_pattern("CreditCardPan"),
            "creditCard"
        );
        assert_eq!(map_data_type_to_scrub_pattern("US_SSN"), "ssn");
        assert_eq!(map_data_type_to_scrub_pattern("PhoneNumber"), "phoneNumber");
        assert_eq!(map_data_type_to_scrub_pattern("IPv4"), "ipAddress");
        assert_eq!(map_data_type_to_scrub_pattern("ZipCode"), "postalCode");
        assert_eq!(map_data_type_to_scrub_pattern("GeoCoord"), "coordinates");
        assert_eq!(
            map_data_type_to_scrub_pattern("ApiSecretToken"),
            "sensitiveKeys"
        );
        assert_eq!(map_data_type_to_scrub_pattern("CustomField"), "namedKeys");

        assert_eq!(
            clean_reason(Some("  spaced   out \n line ")),
            "spaced out line"
        );
        assert_eq!(clean_reason(None), "");
        assert_eq!(
            clean_reason(Some(&"a".repeat(600))).len(),
            MAX_REASON_LENGTH
        );

        let now = Utc::now();
        assert!(parse_accepted_until(None, now).is_ok());
        assert!(parse_accepted_until(Some("2000-01-01"), now).is_err());
        assert!(parse_accepted_until(Some("2099-01-01"), now).is_err());
        assert!(parse_accepted_until(Some("not-a-date"), now).is_err());

        assert!(validate_optional_regex("name", None).is_ok());
        assert!(validate_optional_regex("name", Some("^prod-")).is_ok());
        assert!(validate_optional_regex("name", Some("[unclosed")).is_err());

        let args = json!({ "items": ["  a ", "", "b", 123, "c"] });
        assert_eq!(string_array_arg(&args, "items", 2), vec!["a", "b"]);
        assert!(string_array_arg(&args, "missing", 5).is_empty());
    }

    #[tokio::test]
    async fn tool_decide_data_security_proposal_covers_validation_and_add_data_type_edges(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi")
               VALUES ($1, 1, 'DS Proposal Cov', $2, TRUE)"#,
        )
        .bind(project_id)
        .bind(format!("ds-prop-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
               VALUES ($1, 1, $2, 'Owner', $3)"#,
        )
        .bind(user_id)
        .bind(format!("ds-{}@example.test", user_id.simple()))
        .bind(format!("ds-{}", user_id.simple()))
        .execute(&pool)
        .await?;

        let add_dt_proposal = Uuid::new_v4();
        let done_proposal = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "DataSecurityAiProposal" (
                   "_id", "version", "projectId", "kind", "work", "safety", "autonomy", "status",
                   "title", "planKey", "planFingerprint", "riskScore"
               )
               VALUES ($1, 1, $2, 'AddDataType', 'Classify', 'ChangesWhoIsTold', 'NeedsApproval', 'Proposed', 'Add MRN', 'pk-1', 'fp-1', 20),
                      ($3, 1, $2, 'SetStoreOwners', 'Governance', 'ChangesWhoIsTold', 'NeedsApproval', 'Applied', 'Already done', 'pk-2', 'fp-2', 10)"#,
        )
        .bind(add_dt_proposal)
        .bind(project_id)
        .bind(done_proposal)
        .execute(&pool)
        .await?;

        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let mut props =
            InteractionProps::for_user(user_id.to_string(), Some(project_id.to_string()));
        props.user_tenant_access_permission.insert(
            project_id.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
        );
        let exec = PgClickHouseToolExecutor::new(
            pool.clone(),
            None,
            ToolCallerContext {
                project_id,
                user_id: Some(user_id),
                ai_run_id: None,
                allow_mutations: true,
                shared_report_of: None,
            },
        )
        .with_record_writer(service, props)
        .with_data_security_proposal_backend(Arc::new(StubProposalBackend));

        // Missing proposal id, missing decision, invalid decision.
        assert!(exec
            .tool_decide_data_security_proposal(&json!({}))
            .await
            .is_err());
        assert!(exec
            .tool_decide_data_security_proposal(&json!({
                "dataSecurityAiProposalId": add_dt_proposal.to_string()
            }))
            .await
            .is_err());
        assert!(exec
            .tool_decide_data_security_proposal(&json!({
                "dataSecurityAiProposalId": add_dt_proposal.to_string(),
                "decision": "maybe"
            }))
            .await
            .is_err());
        // Non-Proposed status rejected.
        assert!(exec
            .tool_decide_data_security_proposal(&json!({
                "dataSecurityAiProposalId": done_proposal.to_string(),
                "decision": "approve"
            }))
            .await
            .is_err());
        // Approving AddDataType rejected; fingerprint mismatch rejected; dismissing AddDataType
        // without reason succeeds using default "Not a data type." reason.
        assert!(exec
            .tool_decide_data_security_proposal(&json!({
                "dataSecurityAiProposalId": add_dt_proposal.to_string(),
                "decision": "approve"
            }))
            .await
            .is_err());
        assert!(exec
            .tool_decide_data_security_proposal(&json!({
                "dataSecurityAiProposalId": add_dt_proposal.to_string(),
                "decision": "dismiss",
                "expectedPlanFingerprint": "wrong-fp"
            }))
            .await
            .is_err());
        let dismissed = exec
            .tool_decide_data_security_proposal(&json!({
                "dataSecurityAiProposalId": add_dt_proposal.to_string(),
                "decision": "dismiss",
                "expectedPlanFingerprint": "fp-1"
            }))
            .await?;
        assert!(dismissed.text.contains("\"status\":\"Dismissed\""));
        Ok(())
    }
}

#[cfg(test)]
#[path = "data_security_writes_tests.rs"]
mod coverage_tests;
