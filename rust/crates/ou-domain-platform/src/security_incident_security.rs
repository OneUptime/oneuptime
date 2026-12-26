//! `POST /security-case/incident-security` (`SecurityCaseAPI`, `IncidentSecurity`, `9d77202ce4e`):
//! what Security Events says about an incident, for the Security card on the incident's page:
//!
//! - the cases that declared it (Declare Incident on a case, or a playbook's step), whatever
//!   their status: the attack the outage may be the impact of, with its priority and where it
//!   stands now;
//! - the open cases naming a host, a Docker or Podman host or a Kubernetes cluster the incident
//!   affects (its Affected Resources), by those records' exact names: an outage on web-1 while a
//!   case about web-1 is open is worth knowing about, whichever came first.
//!
//! Read with the caller's own permissions, inside the project, bounded.

use crate::caller::RequestHeaders;
use crate::caller_guard::first_refusal;
use crate::dashboards_integrations::{dashboard_pg_service, map_db_error};
use crate::security_case_values::CaseValues;
use crate::security_data::INCIDENT_SECURITY;
use crate::security_data_hooks::common::{date_of, date_text, object, table};
use crate::security_entity_risk::score::entity_risk_key;
use crate::security_signals::entities::read_security_entities;
use crate::state::PlatformDomainState;
use crate::PlatformError;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_db_pg::{relation_id, DbError, InteractionProps, PgRow, PgService};
use ou_security::log_parsers::helpers::{is_cloud_resource_id_like, MAX_RESOURCE_ID_LENGTH};
use ou_security::log_parsers::js::{js_len, js_trim};
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// The most of an incident's linked records whose names are looked for
/// (`MAX_INCIDENT_RESOURCES`).
pub(crate) const MAX_INCIDENT_RESOURCES: usize = 10;

/// The most cases another product's page lists of each kind (`RESOURCE_SECURITY_MAX_CASES`).
pub(crate) const RESOURCE_SECURITY_MAX_CASES: u32 = 3;

/// The most open cases naming an incident's records that are read to be counted and listed: a
/// bound on the one read here that matches a case's entities, beyond which the count says no
/// more.
pub(crate) const MAX_NAMING_CASES_READ: i64 = 10_000;

/// A name longer than an email address, as SMTP allows it, names no record (`MAX_EMAIL_LENGTH`).
const MAX_EMAIL_LENGTH: usize = 254;

/// A host, container host or cluster the incident affects, with the exact names a security event
/// would give it (`LinkedRecord`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct LinkedRecord {
    kind: &'static str,
    id: String,
    name: String,
    values: Vec<String>,
}

/// `POST /security-case/incident-security` with `{ incidentId }`.
pub(crate) async fn post_incident_security(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let no_params = HashMap::new();
    if let Some(refused) = first_refusal(
        INCIDENT_SECURITY.checks,
        INCIDENT_SECURITY.envelope,
        &state,
        &headers,
        &no_params,
        &body,
    )
    .await
    {
        return refused;
    }
    let props = match headers.props() {
        Ok(props) => props.clone(),
        Err(refused) => return refused.into_response(),
    };
    let project_id = props.normalized_tenant_id().unwrap_or_default();
    let Some(pool) = state.store.pg_pool() else {
        return INCIDENT_SECURITY.unavailable_response();
    };
    let Some(incident_id) = body
        .get("incidentId")
        .and_then(Value::as_str)
        .filter(|id| id.len() == 36 && Uuid::parse_str(id).is_ok())
    else {
        return thrown(
            ExceptionCode::BadDataException,
            "A valid incident ID is required.",
        );
    };
    let service = dashboard_pg_service(pool, &state);
    match read(&service, pool, &project_id, incident_id, &props).await {
        Ok(Some(security)) => Json(security).into_response(),
        Ok(None) => thrown(
            ExceptionCode::NotFoundException,
            "This incident could not be found.",
        ),
        Err(error) => map_db_error(error).into_response(),
    }
}

/// A refusal, as Node's route throws it.
fn thrown(code: ExceptionCode, message: &str) -> Response {
    PlatformError::Thrown {
        code,
        message: message.to_string(),
    }
    .into_response()
}

/// What Security Events says about the incident `incident_id` of `project_id`, read as `props`
/// (`IncidentSecurity.read`): `None` when the caller cannot read the incident.
async fn read(
    service: &PgService,
    pool: &PgPool,
    project_id: &str,
    incident_id: &str,
    props: &InteractionProps,
) -> Result<Option<Value>, DbError> {
    let incidents = table("Incident")?;
    // As Node's select: a column the caller may not read refuses the read, as it does there.
    let select = object([
        ("_id", json!(true)),
        (
            "hosts",
            json!({ "_id": true, "name": true, "hostIdentifier": true }),
        ),
        (
            "dockerHosts",
            json!({ "_id": true, "name": true, "hostIdentifier": true }),
        ),
        (
            "podmanHosts",
            json!({ "_id": true, "name": true, "hostIdentifier": true }),
        ),
        (
            "kubernetesClusters",
            json!({ "_id": true, "name": true, "clusterIdentifier": true }),
        ),
    ]);
    let Some(incident) = service
        .find_by(
            incidents,
            object([
                ("_id", json!(incident_id)),
                ("projectId", json!(project_id)),
            ]),
            Some(&select),
            None,
            0,
            1,
            props,
            false,
        )
        .await?
        .rows
        .into_iter()
        .next()
    else {
        return Ok(None);
    };

    let cases = table("SecurityCase")?;
    let summary = summary_select();
    let declared_by = service
        .find_by(
            cases,
            object([
                ("projectId", json!(project_id)),
                ("incidentId", json!(incident_id)),
            ]),
            Some(&summary),
            Some(&object([("createdAt", json!("DESC"))])),
            0,
            RESOURCE_SECURITY_MAX_CASES,
            props,
            false,
        )
        .await?
        .rows;

    let linked = linked_records(&incident);
    let mut values: Vec<String> = Vec::new();
    for value in linked.iter().flat_map(|record| record.values.iter()) {
        if !values.contains(value) {
            values.push(value.clone());
        }
    }
    let mut answer = json!({
        "declaredBy": declared_by.iter().map(case_json).collect::<Vec<Value>>(),
        "namingItsResources": [],
        "namingItsResourcesCount": 0,
    });
    if values.is_empty() {
        return Ok(Some(answer));
    }
    let project = Uuid::parse_str(project_id)
        .map_err(|_| DbError::BadData("Invalid Project ID".to_string()))?;
    let open_status_ids = CaseValues::read(pool, project)
        .await
        .map_err(DbError::Database)?
        .open_status_ids();
    if open_status_ids.is_empty() {
        return Ok(Some(answer));
    }
    let declared_ids: Vec<Uuid> = declared_by
        .iter()
        .filter_map(|case| case.get("_id").and_then(relation_id::read))
        .filter_map(|id| Uuid::parse_str(&id).ok())
        .collect();
    let named = naming_case_ids(pool, project, &open_status_ids, &declared_ids, &values)
        .await
        .map_err(|error| DbError::Database(error.to_string()))?;
    if named.is_empty() {
        return Ok(Some(answer));
    }
    // The matching cases, as the caller may read them.
    let query = || {
        object([
            ("projectId", json!(project_id)),
            (
                "_id",
                json!({ "_type": "Includes", "value": named.iter().map(Uuid::to_string).collect::<Vec<String>>() }),
            ),
        ])
    };
    let naming = service
        .find_by(
            cases,
            query(),
            Some(&summary),
            Some(&object([("lastDetectedAt", json!("DESC"))])),
            0,
            RESOURCE_SECURITY_MAX_CASES,
            props,
            false,
        )
        .await?
        .rows;
    let count = service
        .count_by(cases, query(), None, props, false)
        .await?
        .count;
    answer["namingItsResourcesCount"] = json!(count);
    answer["namingItsResources"] = Value::Array(
        naming
            .iter()
            .map(|case| {
                let named: HashSet<String> = read_security_entities(case.get("entities"))
                    .iter()
                    .map(|entity| entity_risk_key(&entity.value))
                    .collect();
                let mut found = case_json(case);
                if let Value::Object(fields) = &mut found {
                    fields.insert(
                        "resources".to_string(),
                        Value::Array(
                            linked
                                .iter()
                                .filter(|record| {
                                    record
                                        .values
                                        .iter()
                                        .any(|value| named.contains(&entity_risk_key(value)))
                                })
                                .map(|record| {
                                    json!({ "kind": record.kind, "id": record.id, "name": record.name })
                                })
                                .collect(),
                        ),
                    );
                }
                found
            })
            .collect(),
    );
    Ok(Some(answer))
}

/// The open security cases that name a host or cluster of the incident, as [`read`] lists them:
/// what an investigation of it is told, read as whoever may see the incident.
pub async fn cases_naming_what_it_affects(
    service: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    incident_id: Uuid,
    props: &InteractionProps,
) -> Result<Vec<Value>, DbError> {
    let (project_id, incident_id) = (project_id.to_string(), incident_id.to_string());
    let read = read(service, pool, &project_id, &incident_id, props).await?;
    let naming = read.and_then(|mut read| read.get_mut("namingItsResources").map(Value::take));
    match naming {
        Some(Value::Array(cases)) => Ok(cases),
        _ => Ok(Vec::new()),
    }
}

/// The open cases of `project`, but those in `declared`, whose entities hold any of `values`,
/// whatever their case (`jsonArrayObjectsHaveTextAnyOf` on `entities`' `value`), read as
/// OneUptime and bounded: what the caller may read of them is read as the caller.
async fn naming_case_ids(
    pool: &PgPool,
    project: Uuid,
    open_status_ids: &[Uuid],
    declared: &[Uuid],
    values: &[String],
) -> Result<Vec<Uuid>, sqlx::Error> {
    let texts: Vec<String> = values
        .iter()
        .map(|value| js_trim(&value.to_lowercase()).to_string())
        .collect();
    sqlx::query_scalar(
        r#"SELECT security_case."_id" FROM "SecurityCase" security_case
           WHERE security_case."projectId" = $1
             AND security_case."deletedAt" IS NULL
             AND security_case."securityCaseStatusId" = ANY($2::uuid[])
             AND NOT (security_case."_id" = ANY($3::uuid[]))
             AND EXISTS (
                 SELECT 1 FROM jsonb_array_elements(
                     CASE WHEN jsonb_typeof(security_case."entities") = 'array'
                          THEN security_case."entities" ELSE '[]'::jsonb END
                 ) AS json_array_item(item)
                 WHERE jsonb_typeof(json_array_item.item) = 'object'
                   AND LOWER(json_array_item.item ->> 'value') = ANY($4::text[])
             )
           LIMIT $5"#,
    )
    .bind(project)
    .bind(open_status_ids)
    .bind(declared)
    .bind(&texts)
    .bind(MAX_NAMING_CASES_READ)
    .fetch_all(pool)
    .await
}

/// What a case is read with to be listed on another product's page
/// (`SECURITY_CASE_SUMMARY_SELECT`).
fn summary_select() -> Map<String, Value> {
    object([
        ("_id", json!(true)),
        ("caseNumberWithPrefix", json!(true)),
        ("title", json!(true)),
        ("lastDetectedAt", json!(true)),
        ("entities", json!(true)),
        (
            "securityCasePriority",
            json!({ "name": true, "color": true }),
        ),
        ("securityCaseStatus", json!({ "name": true, "color": true })),
    ])
}

/// A text a row holds, or the value a typed one wraps (`{ "_type": "Color", "value": ... }`).
fn text_of(value: Option<&Value>) -> Option<&str> {
    let value = value?;
    value
        .as_str()
        .or_else(|| value.get("value").and_then(Value::as_str))
        .filter(|text| !text.is_empty())
}

/// A case as another product's page lists it: its number, title, priority and status
/// (`toResourceSecurityCaseJson`).
fn case_json(case: &PgRow) -> Value {
    let mut fields = Map::new();
    fields.insert(
        "id".to_string(),
        json!(case
            .get("_id")
            .and_then(relation_id::read)
            .unwrap_or_default()),
    );
    fields.insert(
        "number".to_string(),
        json!(text_of(case.get("caseNumberWithPrefix")).unwrap_or_default()),
    );
    fields.insert(
        "title".to_string(),
        json!(text_of(case.get("title")).unwrap_or_default()),
    );
    for (relation, name_key, color_key) in [
        ("securityCasePriority", "priorityName", "priorityColor"),
        ("securityCaseStatus", "statusName", "statusColor"),
    ] {
        let related = case.get(relation);
        if let Some(name) = text_of(related.and_then(|row| row.get("name"))) {
            fields.insert(name_key.to_string(), json!(name));
        }
        if let Some(color) = text_of(related.and_then(|row| row.get("color"))) {
            fields.insert(color_key.to_string(), json!(color));
        }
    }
    if let Some(at) = case.get("lastDetectedAt").and_then(date_of) {
        fields.insert("lastDetectedAt".to_string(), json!(date_text(at)));
    }
    Value::Object(fields)
}

/// `getRecordSecurityValues` of names alone: each trimmed and case folded, once - a cloud
/// resource's own ID kept as written - leaving out what is empty or longer than any name.
fn record_security_values(names: &[Option<&str>]) -> Vec<String> {
    let mut values: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for name in names {
        let trimmed = js_trim(name.unwrap_or_default());
        let folded = trimmed.to_lowercase();
        let is_resource_id = is_cloud_resource_id_like(&folded);
        let max_length = if is_resource_id {
            MAX_RESOURCE_ID_LENGTH
        } else {
            MAX_EMAIL_LENGTH
        };
        if folded.is_empty() || seen.contains(&folded) || js_len(&folded) > max_length {
            continue;
        }
        seen.insert(folded.clone());
        values.push(if is_resource_id {
            trimmed.to_string()
        } else {
            folded
        });
    }
    values
}

/// The hosts, container hosts and clusters the incident affects, each with the exact names a
/// security event would give it, at most [`MAX_INCIDENT_RESOURCES`] of them
/// (`getIncidentLinkedRecords`).
fn linked_records(incident: &PgRow) -> Vec<LinkedRecord> {
    let mut records: Vec<LinkedRecord> = Vec::new();
    for (column, kind, identifier) in [
        ("hosts", "Host", "hostIdentifier"),
        ("dockerHosts", "DockerHost", "hostIdentifier"),
        ("podmanHosts", "PodmanHost", "hostIdentifier"),
        (
            "kubernetesClusters",
            "KubernetesCluster",
            "clusterIdentifier",
        ),
    ] {
        let items = incident
            .get(column)
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        for item in items {
            let Some(id) = item.get("_id").and_then(relation_id::read) else {
                continue;
            };
            if records.len() >= MAX_INCIDENT_RESOURCES {
                break;
            }
            let name = text_of(item.get("name"));
            let identifier = text_of(item.get(identifier));
            // A cluster is named by its identifier alone; a host by its identifier and name.
            let names = if kind == "KubernetesCluster" {
                vec![identifier]
            } else {
                vec![identifier, name]
            };
            let values = record_security_values(&names);
            if !values.is_empty() {
                records.push(LinkedRecord {
                    kind,
                    id,
                    name: name.or(identifier).unwrap_or_default().to_string(),
                    values,
                });
            }
        }
    }
    records
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_is_named_by_its_names_folded_and_once_and_a_resource_id_as_written() {
        assert_eq!(
            record_security_values(&[Some("  Web-1 "), Some("web-1"), None, Some("")]),
            vec!["web-1".to_string()]
        );
        let arn = "arn:aws:ec2:us-east-1:111111111111:instance/i-0ABC";
        assert_eq!(
            record_security_values(&[Some(arn), Some("Checkout")]),
            vec![arn.to_string(), "checkout".to_string()]
        );
        let long = "x".repeat(MAX_EMAIL_LENGTH + 1);
        assert!(record_security_values(&[Some(&long)]).is_empty());
    }

    #[test]
    fn an_incident_s_records_are_named_by_kind_at_most_ten() {
        let hosts: Vec<Value> = (0..12)
            .map(|index| {
                json!({ "_id": format!("00000000-0000-0000-0000-{index:012}"), "name": format!("Web {index}"), "hostIdentifier": format!("web-{index}") })
            })
            .collect();
        let incident: PgRow = object([
            ("hosts", Value::Array(hosts)),
            (
                "kubernetesClusters",
                json!([{ "_id": "10000000-0000-0000-0000-000000000000", "name": "Prod", "clusterIdentifier": "prod-eu" }]),
            ),
        ]);
        let records = linked_records(&incident);
        assert_eq!(records.len(), MAX_INCIDENT_RESOURCES);
        assert_eq!(
            records.first(),
            Some(&LinkedRecord {
                kind: "Host",
                id: "00000000-0000-0000-0000-000000000000".to_string(),
                name: "Web 0".to_string(),
                values: vec!["web-0".to_string(), "web 0".to_string()],
            })
        );
        let cluster_only = object([(
            "kubernetesClusters",
            json!([{ "_id": "10000000-0000-0000-0000-000000000000", "name": "Prod", "clusterIdentifier": "prod-eu" }]),
        )]);
        assert_eq!(
            linked_records(&cluster_only),
            vec![LinkedRecord {
                kind: "KubernetesCluster",
                id: "10000000-0000-0000-0000-000000000000".to_string(),
                name: "Prod".to_string(),
                values: vec!["prod-eu".to_string()],
            }]
        );
    }

    #[test]
    fn a_case_is_listed_with_its_number_title_priority_and_status() {
        let case: PgRow = object([
            ("_id", json!("20000000-0000-0000-0000-000000000000")),
            ("caseNumberWithPrefix", json!("SC-7")),
            ("title", json!("Brute force on web-1")),
            (
                "securityCasePriority",
                json!({ "name": "High", "color": { "_type": "Color", "value": "#ef4444" } }),
            ),
            ("securityCaseStatus", json!({ "name": "Investigating" })),
            ("lastDetectedAt", json!("2026-12-18T10:00:00.000Z")),
        ]);
        assert_eq!(
            case_json(&case),
            json!({
                "id": "20000000-0000-0000-0000-000000000000",
                "number": "SC-7",
                "title": "Brute force on web-1",
                "priorityName": "High",
                "priorityColor": "#ef4444",
                "statusName": "Investigating",
                "lastDetectedAt": "2026-12-18T10:00:00.000Z",
            })
        );
    }
}
