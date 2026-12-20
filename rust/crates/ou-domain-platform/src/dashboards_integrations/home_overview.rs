use super::*;
use crate::state::{CallerPrincipal, PlatformDomainState, SloStatus};
use crate::{PlatformError, RequestHeaders};
use axum::body::Bytes;
use axum::extract::State;
use axum::Json;
use chrono::{DateTime, Utc};
use ou_base_api::wire_response::encode_row_for_wire;
use ou_db_pg::{DbError, FindBy, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::Duration;

pub(super) fn read_home_overview_string_list(
    obj: &Map<String, Value>,
    field: &str,
    allowed: &[&str],
    unknown: &mut Vec<String>,
) -> Vec<String> {
    let Some(raw) = obj.get(field) else {
        return Vec::new();
    };
    if raw.is_null() {
        return Vec::new();
    }
    let Some(arr) = raw.as_array() else {
        unknown.push(raw.to_string());
        return Vec::new();
    };
    let mut asked: Vec<String> = Vec::with_capacity(arr.len());
    for entry in arr {
        let name = match entry {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        if !allowed.contains(&name.as_str()) {
            unknown.push(name);
        } else {
            asked.push(name);
        }
    }
    // Preserve canonical Node order, deduplicated.
    allowed
        .iter()
        .filter(|candidate| asked.iter().any(|name| name == *candidate))
        .map(|candidate| (*candidate).to_string())
        .collect()
}

pub(super) fn read_home_overview_owners(
    value: Option<&Value>,
) -> Result<Option<Value>, PlatformError> {
    let Some(raw) = value.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let Some(obj) = raw.as_object() else {
        return Err(PlatformError::BadData(
            r#""owners" is the Owner filter, sent as a list's query sends it: {"_type": "OwnedBy", "match": "AnyOf", "userIds": [...], "teamIds": [...]}."#.to_string(),
        ));
    };
    if obj.get("_type").and_then(Value::as_str) != Some("OwnedBy") {
        return Err(PlatformError::BadData(
            r#""owners" is the Owner filter, sent as a list's query sends it: {"_type": "OwnedBy", "match": "AnyOf", "userIds": [...], "teamIds": [...]}."#.to_string(),
        ));
    }
    if let Some(mode) = obj.get("match").and_then(Value::as_str) {
        if !matches!(mode, "AnyOf" | "NoneOf" | "AnyOwner" | "NoOwner") {
            return Err(PlatformError::BadData(format!(
                "Unsupported OwnedBy match mode '{mode}'. Expected AnyOf, NoneOf, AnyOwner, or NoOwner."
            )));
        }
    }
    Ok(Some(raw.clone()))
}

pub(super) fn with_owners_query(
    mut query: Map<String, Value>,
    owners: Option<&Value>,
) -> Map<String, Value> {
    if let Some(owned_by) = owners {
        query.insert("owners".to_string(), owned_by.clone());
    }
    query
}

pub(super) async fn read_home_overview_page(
    service: &PgService,
    table_name: &str,
    query: Map<String, Value>,
    select: Map<String, Value>,
    sort: Map<String, Value>,
    props: &InteractionProps,
) -> Result<Value, DbError> {
    let table = db_table(table_name)?;
    let mut find_by = FindBy::new(query.clone(), props.clone());
    find_by.select = Some(select);
    find_by.sort = Some(sort);
    find_by.skip = 0;
    find_by.limit = HOME_ATTENTION_LIST_LIMIT as u32;

    let (list_res, count_res) = tokio::try_join!(
        service.find_with(table, find_by),
        service.count_by(table, query, None, props, false),
    )?;

    let items: Vec<Value> = list_res
        .rows
        .into_iter()
        .map(|row| Value::Object(encode_row_for_wire(table, row)))
        .collect();
    Ok(json!({ "items": items, "count": count_res.count }))
}

pub(super) async fn read_home_overview_part_pg(
    service: &PgService,
    part: &str,
    project_id: &str,
    props: &InteractionProps,
    owners: Option<&Value>,
) -> Result<Value, DbError> {
    match part {
        "activeIncidents" => {
            let state_ids =
                resolve_unresolved_state_ids(service, "IncidentState", project_id).await?;
            if state_ids.is_empty() {
                return Ok(json!({ "items": [], "count": 0 }));
            }
            let query = with_owners_query(
                json_object([
                    ("projectId", json!(project_id)),
                    ("currentIncidentStateId", includes_value(&state_ids)),
                ]),
                owners,
            );
            let mut select = json_object([
                ("_id", json!(true)),
                ("title", json!(true)),
                ("incidentNumber", json!(true)),
                ("incidentNumberWithPrefix", json!(true)),
                ("isPrivate", json!(true)),
                ("declaredAt", json!(true)),
                ("createdAt", json!(true)),
                (
                    "currentIncidentState",
                    json!({ "_id": true, "name": true, "color": true }),
                ),
                (
                    "incidentSeverity",
                    json!({ "_id": true, "name": true, "color": true }),
                ),
                ("monitors", json!({ "_id": true, "name": true })),
            ]);
            // Keep `monitors` only if caller may read Monitor through Incident.
            select =
                service
                    .rbac()
                    .without_unreadable_columns(db_table("Incident")?, &select, props);
            read_home_overview_page(
                service,
                "Incident",
                query,
                select,
                json_object([("createdAt", json!("DESC"))]),
                props,
            )
            .await
        }
        "activeAlerts" => {
            let state_ids = resolve_unresolved_state_ids(service, "AlertState", project_id).await?;
            if state_ids.is_empty() {
                return Ok(json!({ "items": [], "count": 0 }));
            }
            let query = with_owners_query(
                json_object([
                    ("projectId", json!(project_id)),
                    ("currentAlertStateId", includes_value(&state_ids)),
                ]),
                owners,
            );
            let select = json_object([
                ("_id", json!(true)),
                ("title", json!(true)),
                ("alertNumber", json!(true)),
                ("alertNumberWithPrefix", json!(true)),
                ("createdAt", json!(true)),
                (
                    "currentAlertState",
                    json!({ "_id": true, "name": true, "color": true }),
                ),
                (
                    "alertSeverity",
                    json!({ "_id": true, "name": true, "color": true }),
                ),
            ]);
            read_home_overview_page(
                service,
                "Alert",
                query,
                select,
                json_object([("createdAt", json!("DESC"))]),
                props,
            )
            .await
        }
        "notOperationalMonitors" => {
            let query = with_owners_query(
                json_object([
                    ("projectId", json!(project_id)),
                    ("isArchived", json!(false)),
                    ("disableActiveMonitoring", json!(false)),
                    (
                        "currentMonitorStatus",
                        json!({
                            "isOperationalState": false,
                            "projectId": project_id,
                        }),
                    ),
                ]),
                owners,
            );
            let select = json_object([
                ("_id", json!(true)),
                ("name", json!(true)),
                ("monitorType", json!(true)),
                (
                    "currentMonitorStatus",
                    json!({ "_id": true, "name": true, "color": true }),
                ),
            ]);
            read_home_overview_page(
                service,
                "Monitor",
                query,
                select,
                json_object([("name", json!("ASC"))]),
                props,
            )
            .await
        }
        "ongoingMaintenance" => {
            let state_ids = resolve_in_progress_maintenance_state_ids(service, project_id).await?;
            if state_ids.is_empty() {
                return Ok(json!({ "items": [], "count": 0 }));
            }
            let query = with_owners_query(
                json_object([
                    ("projectId", json!(project_id)),
                    (
                        "currentScheduledMaintenanceStateId",
                        includes_value(&state_ids),
                    ),
                ]),
                owners,
            );
            let select = json_object([
                ("_id", json!(true)),
                ("title", json!(true)),
                ("startsAt", json!(true)),
                ("endsAt", json!(true)),
                (
                    "currentScheduledMaintenanceState",
                    json!({ "_id": true, "name": true, "color": true }),
                ),
            ]);
            read_home_overview_page(
                service,
                "ScheduledMaintenance",
                query,
                select,
                json_object([("startsAt", json!("ASC"))]),
                props,
            )
            .await
        }
        "slosNeedingAttention" => {
            let query = with_owners_query(
                json_object([
                    ("projectId", json!(project_id)),
                    ("isEnabled", json!(true)),
                    ("isArchived", json!(false)),
                    (
                        "sloStatus",
                        includes_value(&["At Risk", "Budget Exhausted"]),
                    ),
                ]),
                owners,
            );
            let select = json_object([
                ("_id", json!(true)),
                ("name", json!(true)),
                ("sloStatus", json!(true)),
                ("targetPercentage", json!(true)),
                ("currentSliPercentage", json!(true)),
                ("errorBudgetRemainingPercentage", json!(true)),
            ]);
            read_home_overview_page(
                service,
                "ServiceLevelObjective",
                query,
                select,
                json_object([("errorBudgetRemainingPercentage", json!("ASC"))]),
                props,
            )
            .await
        }
        _ => Ok(json!({ "items": [], "count": 0 })),
    }
}

pub(super) async fn read_home_overview_total_pg(
    service: &PgService,
    total: &str,
    project_id: &str,
    props: &InteractionProps,
) -> Result<u64, DbError> {
    let table_name = match total {
        "totalMonitors" => "Monitor",
        "totalSlos" => "ServiceLevelObjective",
        _ => return Ok(0),
    };
    let query = json_object([
        ("projectId", json!(project_id)),
        ("isArchived", json!(false)),
    ]);
    Ok(service
        .count_by(db_table(table_name)?, query, None, props, false)
        .await?
        .count)
}

pub(super) async fn read_home_overview_signal_pg(
    service: &PgService,
    signal: &str,
    project_id: &str,
    props: &InteractionProps,
    principal: &CallerPrincipal,
    now: DateTime<Utc>,
) -> Result<Value, DbError> {
    match signal {
        "openSecurityCases" => {
            let open_ids =
                resolve_open_security_case_status_ids(service, project_id, props).await?;
            if open_ids.is_empty() {
                return Ok(json!({ "items": [], "count": 0 }));
            }
            let query = json_object([
                ("projectId", json!(project_id)),
                ("securityCaseStatusId", includes_value(&open_ids)),
            ]);
            let select = json_object([
                ("_id", json!(true)),
                ("title", json!(true)),
                ("caseNumber", json!(true)),
                ("caseNumberWithPrefix", json!(true)),
                ("lastDetectedAt", json!(true)),
                ("createdAt", json!(true)),
                (
                    "securityCaseStatus",
                    json!({ "_id": true, "name": true, "color": true }),
                ),
                (
                    "securityCasePriority",
                    json!({ "_id": true, "name": true, "color": true }),
                ),
            ]);
            read_home_overview_page(
                service,
                "SecurityCase",
                query,
                select,
                json_object([("lastDetectedAt", json!("DESC"))]),
                props,
            )
            .await
        }
        "pendingSecurityApprovals" => {
            let run_table = db_table("SecurityPlaybookRun")?;
            let raw_select = json_object([
                ("_id", json!(true)),
                ("playbookName", json!(true)),
                ("securityCaseId", json!(true)),
                ("createdAt", json!(true)),
                (
                    "securityCase",
                    json!({
                        "_id": true,
                        "title": true,
                        "caseNumber": true,
                        "caseNumberWithPrefix": true,
                    }),
                ),
            ]);
            let select = service
                .rbac()
                .without_unreadable_columns(run_table, &raw_select, props);
            let query = json_object([
                ("projectId", json!(project_id)),
                ("status", json!("Waiting for Approval")),
            ]);
            read_home_overview_page(
                service,
                "SecurityPlaybookRun",
                query,
                select,
                json_object([("createdAt", json!("DESC"))]),
                props,
            )
            .await
        }
        "openDataSecurityIssues" => {
            let query = json_object([("projectId", json!(project_id)), ("status", json!("Open"))]);
            let select = json_object([
                ("_id", json!(true)),
                ("title", json!(true)),
                ("severity", json!(true)),
                ("riskScore", json!(true)),
                ("lastDetectedAt", json!(true)),
                ("createdAt", json!(true)),
            ]);
            read_home_overview_page(
                service,
                "DataSecurityIssue",
                query,
                select,
                json_object([("riskScore", json!("DESC"))]),
                props,
            )
            .await
        }
        "openDataObservabilityIssues" => {
            let (items, count) =
                read_data_observability_attention_items(service, project_id, props, principal, now)
                    .await?;
            Ok(json!({ "items": items, "count": count }))
        }
        "unresolvedExceptions" => {
            let query = json_object([
                ("projectId", json!(project_id)),
                ("isResolved", json!(false)),
                ("isArchived", json!(false)),
                (
                    "mergedIntoTelemetryExceptionId",
                    json!({ "_type": "IsNull" }),
                ),
            ]);
            let select = json_object([
                ("_id", json!(true)),
                ("exceptionType", json!(true)),
                ("message", json!(true)),
                ("occuranceCount", json!(true)),
                ("lastSeenAt", json!(true)),
                ("unhandled", json!(true)),
            ]);
            read_home_overview_page(
                service,
                "TelemetryException",
                query,
                select,
                json_object([("lastSeenAt", json!("DESC"))]),
                props,
            )
            .await
        }
        "newAiInsights" => {
            let query = json_object([
                ("projectId", json!(project_id)),
                ("status", includes_value(&["ActionRequired", "Detected"])),
            ]);
            let select = json_object([
                ("_id", json!(true)),
                ("title", json!(true)),
                ("severity", json!(true)),
                ("status", json!(true)),
                ("createdAt", json!(true)),
            ]);
            read_home_overview_page(
                service,
                "AIInsight",
                query,
                select,
                json_object([("createdAt", json!("DESC"))]),
                props,
            )
            .await
        }
        _ => Ok(json!({ "items": [], "count": 0 })),
    }
}

pub(super) async fn dashboard_home_overview(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    let principal = headers.require_principal()?;
    let props = headers.props()?.clone();

    let req_obj = parse_optional_json_object(&body)?;
    let mut unknown_names: Vec<String> = Vec::new();
    let parts =
        read_home_overview_string_list(&req_obj, "parts", HOME_OVERVIEW_PARTS, &mut unknown_names);
    let totals = read_home_overview_string_list(
        &req_obj,
        "totals",
        HOME_OVERVIEW_TOTALS,
        &mut unknown_names,
    );
    let signals = read_home_overview_string_list(
        &req_obj,
        "signals",
        HOME_OVERVIEW_SIGNALS,
        &mut unknown_names,
    );
    let owners = read_home_overview_owners(req_obj.get("owners"))?;

    if !unknown_names.is_empty() {
        let quoted: Vec<String> = unknown_names.iter().map(|n| format!("\"{n}\"")).collect();
        return Err(PlatformError::BadData(format!(
            "Home has no part, total or signal named {}. Ask for parts among {}; totals among {}; and signals among {}.",
            quoted.join(", "),
            HOME_OVERVIEW_PARTS.join(", "),
            HOME_OVERVIEW_TOTALS.join(", "),
            HOME_OVERVIEW_SIGNALS.join(", "),
        )));
    }

    let Some(project_id) = props.normalized_tenant_id() else {
        return Err(PlatformError::BadData(
            "Home reads one project: send the project's ID in the tenantid header.".to_string(),
        ));
    };

    if !principal.is_master_admin && !principal.is_project_member {
        return Err(PlatformError::NotAuthorized(
            "You are not a member of this project.".to_string(),
        ));
    }

    let mut project_props = props;
    project_props.tenant_id = Some(project_id.clone());
    project_props.is_root = false;
    project_props.is_multi_tenant_request = false;

    let mut out = Map::new();

    if let Some(pool) = state.store.pg_pool() {
        let service = Arc::new(dashboard_pg_service(pool, &state));
        let now = state.config.now();
        let has_core = !parts.is_empty() || !totals.is_empty();

        // Start signals concurrently beside parts and totals.
        let signal_handles: Vec<(String, tokio::task::JoinHandle<Value>)> = signals
            .iter()
            .map(|signal| {
                let sig = signal.clone();
                let svc = Arc::clone(&service);
                let pid = project_id.clone();
                let p_props = project_props.clone();
                let p_principal = principal.clone();
                let handle = tokio::spawn(async move {
                    match read_home_overview_signal_pg(
                        &svc,
                        &sig,
                        &pid,
                        &p_props,
                        &p_principal,
                        now,
                    )
                    .await
                    {
                        Ok(val) => val,
                        Err(ref err) if is_permission_refusal(err) => {
                            json!({ "items": [], "count": 0 })
                        }
                        Err(err) => {
                            tracing::error!(
                                signal = %sig,
                                project_id = %pid,
                                error = %err,
                                "Home could not read signal; returning empty."
                            );
                            json!({ "items": [], "count": 0 })
                        }
                    }
                });
                (signal.clone(), handle)
            })
            .collect();

        // Execute parts and totals concurrently; propagate any permission or DB error.
        let parts_futs = parts.iter().map(|part| {
            let service = &service;
            let project_id = &project_id;
            let project_props = &project_props;
            let owners = owners.as_ref();
            async move {
                let val =
                    read_home_overview_part_pg(service, part, project_id, project_props, owners)
                        .await
                        .map_err(map_db_error)?;
                Ok::<(String, Value), PlatformError>((part.clone(), val))
            }
        });
        let totals_futs = totals.iter().map(|total| {
            let service = &service;
            let project_id = &project_id;
            let project_props = &project_props;
            async move {
                let count = read_home_overview_total_pg(service, total, project_id, project_props)
                    .await
                    .map_err(map_db_error)?;
                Ok::<(String, u64), PlatformError>((total.clone(), count))
            }
        });

        let (part_results, total_results) = tokio::try_join!(
            futures::future::try_join_all(parts_futs),
            futures::future::try_join_all(totals_futs),
        )?;

        for (part, val) in part_results {
            out.insert(part, val);
        }
        for (total, count) in total_results {
            out.insert(total, json!(count));
        }

        // Wait for signals up to the grace period when parts/totals were also requested,
        // or wait fully when only signals were requested.
        let deadline = has_core.then(|| {
            tokio::time::Instant::now() + Duration::from_millis(HOME_OVERVIEW_SIGNAL_GRACE_MS)
        });
        for (signal, mut handle) in signal_handles {
            let val = match deadline {
                Some(dl) => match tokio::time::timeout_at(dl, &mut handle).await {
                    Ok(Ok(v)) => v,
                    Ok(Err(_)) => json!({ "items": [], "count": 0 }),
                    Err(_) => {
                        handle.abort();
                        json!({ "items": [], "count": 0, "isLate": true })
                    }
                },
                None => handle
                    .await
                    .unwrap_or_else(|_| json!({ "items": [], "count": 0 })),
            };
            out.insert(signal, val);
        }

        return Ok(Json(Value::Object(out)));
    }

    // In-memory store fallback for unit tests without PostgreSQL.
    for part in parts {
        let (items, count) = match part.as_str() {
            "ongoingMaintenance" => {
                let items = state.store.list_scheduled_maintenances(&project_id).await?;
                let ongoing: Vec<_> = items
                    .into_iter()
                    .filter(|m| m.current_state_name.eq_ignore_ascii_case("Ongoing"))
                    .collect();
                let count = ongoing.len() as i64;
                let list: Vec<Value> = ongoing
                    .into_iter()
                    .take(HOME_ATTENTION_LIST_LIMIT)
                    .map(|m| json!({ "_id": m.id, "title": m.title }))
                    .collect();
                (list, count)
            }
            "slosNeedingAttention" => {
                let slos = state.store.list_slos(&project_id).await?;
                let matching: Vec<_> = slos
                    .into_iter()
                    .filter(|s| matches!(s.status, SloStatus::AtRisk | SloStatus::BudgetExhausted))
                    .collect();
                let count = matching.len() as i64;
                let items: Vec<Value> = matching
                    .into_iter()
                    .take(HOME_ATTENTION_LIST_LIMIT)
                    .map(|s| json!({ "_id": s.id, "name": s.name, "sloStatus": s.status }))
                    .collect();
                (items, count)
            }
            _ => (Vec::new(), 0),
        };
        out.insert(part, json!({ "items": items, "count": count }));
    }

    for total in totals {
        let count: i64 = match total.as_str() {
            "totalSlos" => state.store.list_slos(&project_id).await?.len() as i64,
            _ => 0,
        };
        out.insert(total, json!(count));
    }

    for signal in signals {
        let val = match signal.as_str() {
            "openSecurityCases" => {
                let cases = state.store.list_security_cases(&project_id).await?;
                let count = cases.len() as i64;
                let items: Vec<Value> = cases
                    .into_iter()
                    .take(HOME_ATTENTION_LIST_LIMIT)
                    .map(|c| json!({ "_id": c.id, "title": c.title }))
                    .collect();
                json!({ "items": items, "count": count })
            }
            _ => json!({ "items": [], "count": 0 }),
        };
        out.insert(signal, val);
    }

    Ok(Json(Value::Object(out)))
}
