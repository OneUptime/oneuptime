use super::*;
use crate::data_observability::attention::needs_someone::NeedsSomeone;
use crate::data_observability::attention::AttentionItem;
use crate::state::{CallerPrincipal, PlatformDomainState, SloStatus};
use crate::{PlatformError, RequestHeaders};
use axum::body::Bytes;
use axum::extract::State;
use axum::Json;
use chrono::{DateTime, Utc};
use ou_base_api::wire_response::encode_row_for_wire;
use ou_db_pg::{DbError, FindBy, InteractionProps, PgService};
use ou_wire::OwnedByFilter;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;
use whose_rows::{id_of, whose_rows, Reader};

mod whose_rows;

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
    OwnedByFilter::read(obj).map_err(PlatformError::BadData)?;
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

/// One of the lists of what needs attention.
struct AttentionList {
    table: &'static str,
    /// What the list counts.
    counted: Map<String, Value>,
    /// What it shows, a query after another until it is full: together they find what `counted` does.
    shown: Vec<Map<String, Value>>,
    select: Map<String, Value>,
    sort: Map<String, Value>,
}

/// The first rows of a list, how many it holds, and whose each row shown is.
async fn read_attention_list(
    service: &PgService,
    list: AttentionList,
    reader: &Reader<'_>,
) -> Result<Value, DbError> {
    let table = db_table(list.table)?;
    let shown = async {
        let mut rows: Vec<Map<String, Value>> = Vec::with_capacity(HOME_ATTENTION_LIST_LIMIT);
        for query in list.shown {
            let room = HOME_ATTENTION_LIST_LIMIT - rows.len();
            if room == 0 {
                break;
            }
            let mut find_by = FindBy::new(query, reader.props.clone());
            find_by.select = Some(list.select.clone());
            find_by.sort = Some(list.sort.clone());
            find_by.limit = room as u32;
            for row in service.find_with(table, find_by).await?.rows {
                // One picked up between the two reads is found by both.
                if !rows.iter().any(|listed| id_of(listed) == id_of(&row)) {
                    rows.push(row);
                }
            }
        }
        Ok(rows)
    };
    let (rows, count) = tokio::try_join!(
        shown,
        service.count_by(table, list.counted, None, reader.props, false),
    )?;
    let ids: Vec<Uuid> = rows.iter().filter_map(id_of).collect();
    let whose = whose_rows(service, table, &ids, reader).await;
    let items: Vec<Value> = rows
        .into_iter()
        .map(|row| Value::Object(encode_row_for_wire(table, row)))
        .collect();
    Ok(json!({ "items": items, "count": count.count, "whose": whose }))
}

/// A list of incidents or alerts, narrowed by their state in `state_column`: what nobody has
/// picked up before what somebody has, however old, so newer work under way never hides it.
fn waiting_first(
    query: &Map<String, Value>,
    state_column: &str,
    states: &OpenStates,
) -> (Map<String, Value>, Vec<Map<String, Value>>) {
    let in_states = |ids: &[String]| {
        let mut narrowed = query.clone();
        narrowed.insert(state_column.to_string(), includes_value(ids));
        narrowed
    };
    let counted = in_states(&[states.created.as_slice(), states.picked_up.as_slice()].concat());
    let shown = [&states.created, &states.picked_up]
        .into_iter()
        .filter(|ids| !ids.is_empty())
        .map(|ids| in_states(ids))
        .collect();
    (counted, shown)
}

/// What a state's row on Home says of it.
fn state_columns() -> Value {
    json!({ "_id": true, "name": true, "color": true, "isCreatedState": true })
}

async fn read_home_overview_part_pg(
    service: &PgService,
    part: &str,
    owners: Option<&Value>,
    reader: &Reader<'_>,
) -> Result<Value, DbError> {
    let (project_id, props) = (reader.project_id, reader.props);
    let of_the_project = with_owners_query(json_object([("projectId", json!(project_id))]), owners);
    let named = || json!({ "_id": true, "name": true, "color": true });
    let list = match part {
        "activeIncidents" => {
            let states = resolve_open_states(service, "IncidentState", project_id).await?;
            let (counted, shown) =
                waiting_first(&of_the_project, "currentIncidentStateId", &states);
            let select = json_object([
                ("_id", json!(true)),
                ("title", json!(true)),
                ("incidentNumber", json!(true)),
                ("incidentNumberWithPrefix", json!(true)),
                ("isPrivate", json!(true)),
                ("declaredAt", json!(true)),
                ("createdAt", json!(true)),
                ("currentIncidentState", state_columns()),
                ("incidentSeverity", named()),
                ("monitors", json!({ "_id": true, "name": true })),
            ]);
            AttentionList {
                table: "Incident",
                counted,
                shown,
                // Keep `monitors` only if caller may read Monitor through Incident.
                select: service.rbac().without_unreadable_columns(
                    db_table("Incident")?,
                    &select,
                    props,
                ),
                sort: json_object([("createdAt", json!("DESC"))]),
            }
        }
        "activeAlerts" => {
            let states = resolve_open_states(service, "AlertState", project_id).await?;
            let (counted, shown) = waiting_first(&of_the_project, "currentAlertStateId", &states);
            AttentionList {
                table: "Alert",
                counted,
                shown,
                select: json_object([
                    ("_id", json!(true)),
                    ("title", json!(true)),
                    ("alertNumber", json!(true)),
                    ("alertNumberWithPrefix", json!(true)),
                    ("createdAt", json!(true)),
                    ("currentAlertState", state_columns()),
                    ("alertSeverity", named()),
                ]),
                sort: json_object([("createdAt", json!("DESC"))]),
            }
        }
        "notOperationalMonitors" => {
            let mut query = of_the_project;
            query.extend(json_object([
                ("isArchived", json!(false)),
                ("disableActiveMonitoring", json!(false)),
                (
                    "currentMonitorStatus",
                    json!({
                        "isOperationalState": false,
                        "projectId": project_id,
                    }),
                ),
            ]));
            AttentionList {
                table: "Monitor",
                counted: query.clone(),
                shown: vec![query],
                select: json_object([
                    ("_id", json!(true)),
                    ("name", json!(true)),
                    ("monitorType", json!(true)),
                    ("currentMonitorStatus", named()),
                ]),
                sort: json_object([("name", json!("ASC"))]),
            }
        }
        "ongoingMaintenance" => {
            let state_ids = resolve_in_progress_maintenance_state_ids(service, project_id).await?;
            if state_ids.is_empty() {
                return Ok(json!({ "items": [], "count": 0 }));
            }
            let mut query = of_the_project;
            query.insert(
                "currentScheduledMaintenanceStateId".to_string(),
                includes_value(&state_ids),
            );
            AttentionList {
                table: "ScheduledMaintenance",
                counted: query.clone(),
                shown: vec![query],
                select: json_object([
                    ("_id", json!(true)),
                    ("title", json!(true)),
                    ("startsAt", json!(true)),
                    ("endsAt", json!(true)),
                    ("currentScheduledMaintenanceState", named()),
                ]),
                sort: json_object([("startsAt", json!("ASC"))]),
            }
        }
        "slosNeedingAttention" => {
            let mut query = of_the_project;
            query.extend(json_object([
                ("isEnabled", json!(true)),
                ("isArchived", json!(false)),
                (
                    "sloStatus",
                    includes_value(&["At Risk", "Budget Exhausted"]),
                ),
            ]));
            AttentionList {
                table: "ServiceLevelObjective",
                counted: query.clone(),
                shown: vec![query],
                select: json_object([
                    ("_id", json!(true)),
                    ("name", json!(true)),
                    ("sloStatus", json!(true)),
                    ("targetPercentage", json!(true)),
                    ("currentSliPercentage", json!(true)),
                    ("errorBudgetRemainingPercentage", json!(true)),
                ]),
                sort: json_object([("errorBudgetRemainingPercentage", json!("ASC"))]),
            }
        }
        _ => return Ok(json!({ "items": [], "count": 0 })),
    };
    // A project with no open state has nothing open.
    if list.shown.is_empty() {
        return Ok(json!({ "items": [], "count": 0 }));
    }
    read_attention_list(service, list, reader).await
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
            let (pool, scope) = data_observability_of(service, project_id, props, principal)?;
            let needs = NeedsSomeone::of(service, pool, &scope, now).await?;
            let count = needs.count().await?;
            let worst = needs.worst(HOME_ATTENTION_LIST_LIMIT).await?;
            let items: Vec<Value> = worst.iter().map(AttentionItem::to_json).collect();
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
                // What asks for attention: what is only noted is counted on the page itself.
                ("status", json!("ActionRequired")),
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
                let handle = ou_runtime::requests::spawn(async move {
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
        let reader = Reader::new(&project_id, &project_props, state.responders.as_deref());
        let parts_futs = parts.iter().map(|part| {
            let service = &service;
            let reader = &reader;
            let owners = owners.as_ref();
            async move {
                let val = read_home_overview_part_pg(service, part, owners, reader)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build_api_router;
    use crate::caller::PlatformAuth;
    use crate::state::{
        InMemoryPlatformStore, ScheduledMaintenanceRecord, SecurityCaseRecord, SliType,
        SloMultiMonitorMode, SloRecord, SloWindowType,
    };
    use axum::body::Body;
    use axum::http::{header, Method, Request, StatusCode};
    use http_body_util::BodyExt;
    use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
    use ou_db_pg::props::{PlanType, UserPermission, UserTenantAccessPermission};
    use std::collections::BTreeMap;
    use tower::ServiceExt;
    use uuid::Uuid;

    type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

    #[test]
    fn home_overview_list_and_owners_parsers_validate_inputs() {
        let mut unknown = Vec::new();
        let parsed = read_home_overview_string_list(
            &json!({ "parts": ["ongoingMaintenance", "bogus", 42] })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            "parts",
            &["slosNeedingAttention", "ongoingMaintenance"],
            &mut unknown,
        );
        assert_eq!(parsed, vec!["ongoingMaintenance"]);
        assert_eq!(unknown.len(), 2);

        let mut bad_type = Vec::new();
        assert!(read_home_overview_string_list(
            &json!({ "parts": "not-an-array" })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            "parts",
            &["ongoingMaintenance"],
            &mut bad_type,
        )
        .is_empty());
        assert_eq!(bad_type.len(), 1);

        assert!(read_home_overview_owners(None).is_ok());
        assert!(read_home_overview_owners(Some(&Value::Null)).is_ok());
        assert!(read_home_overview_owners(Some(&json!("bad"))).is_err());
        assert!(read_home_overview_owners(Some(&json!({ "_type": "Other" }))).is_err());
        assert!(
            read_home_overview_owners(Some(&json!({ "_type": "OwnedBy", "match": "Bad" })))
                .is_err()
        );
        assert!(
            read_home_overview_owners(Some(&json!({ "_type": "OwnedBy", "match": "NoneOf" })))
                .is_err()
        );
        let ok_owner = read_home_overview_owners(Some(&json!({
            "_type": "OwnedBy", "match": "AnyOf", "userIds": ["u1"]
        })));
        assert!(ok_owner.is_ok());
        let q = with_owners_query(Map::new(), ok_owner.ok().flatten().as_ref());
        assert!(q.contains_key("owners"));
    }

    #[tokio::test]
    async fn in_memory_home_overview_returns_ongoing_maintenance_slos_totals_and_cases(
    ) -> TestResult {
        let project_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        let mem = Arc::new(InMemoryPlatformStore::new());
        mem.seed_scheduled_maintenance(ScheduledMaintenanceRecord {
            id: Uuid::new_v4().to_string(),
            project_id: project_id.to_string(),
            title: "DB Maintenance".into(),
            description: "Upgrade".into(),
            current_state_name: "Ongoing".into(),
            starts_at: Utc::now(),
            ends_at: Utc::now() + chrono::Duration::hours(1),
            status_page_ids: Vec::new(),
            is_visible_on_status_page: true,
            publish_on_status_page_at: None,
            updated_at: Utc::now(),
        });
        mem.seed_slo(SloRecord {
            id: Uuid::new_v4().to_string(),
            project_id: project_id.to_string(),
            name: "Checkout SLO".into(),
            target_percentage: 99.9,
            window_type: SloWindowType::Rolling,
            window_days: Some(30),
            timezone: Some("UTC".into()),
            multi_monitor_mode: SloMultiMonitorMode::AnyDown,
            monitor_ids: Vec::new(),
            monitor_names: BTreeMap::new(),
            downtime_status_ids: Vec::new(),
            monitor_timelines: Vec::new(),
            event_buckets: Vec::new(),
            metric_query_config: None,
            status: SloStatus::AtRisk,
            sli_type: SliType::MonitorUptime,
            at_risk_threshold_percentage: 25.0,
            active_policy_tier_id: None,
            active_policy_tier_name: None,
            deployments_allowed: true,
            deployments_frozen_at: None,
        });
        crate::state::PlatformStore::upsert_security_case(
            mem.as_ref(),
            SecurityCaseRecord {
                id: Uuid::new_v4().to_string(),
                project_id: project_id.to_string(),
                title: "Suspicious Login".into(),
                status: "Open".into(),
                severity: "High".into(),
                declared_incident_id: None,
                ai_triage_status: "Idle".into(),
                ai_response_status: "Idle".into(),
                ai_response_actions: BTreeMap::new(),
                evidence_files: BTreeMap::new(),
                attached_events: Vec::new(),
            },
        )
        .await?;

        let resolver = Arc::new(InMemoryAuthResolver::default());
        resolver.add_project(ProjectAuthState {
            project_id: project_id.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        resolver.set_user_tenant_permissions(
            user_id.to_string(),
            project_id.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        let tok = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: user_id.to_string(),
            session_id: None,
            is_master_admin: false,
            exp: None,
        })?;
        let base = PlatformDomainState::in_memory();
        let state = Arc::new(PlatformDomainState {
            store: Arc::clone(&mem) as Arc<dyn crate::state::PlatformStore>,
            ..base
        });
        let app = build_api_router(state, PlatformAuth::new(resolver as Arc<dyn AuthResolver>));
        let req = Request::builder()
            .method(Method::POST)
            .uri("/api/dashboard/home-overview")
            .header(header::AUTHORIZATION, format!("Bearer {tok}"))
            .header("tenantid", project_id.to_string())
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({
                    "parts": ["ongoingMaintenance", "slosNeedingAttention", "activeIncidents"],
                    "totals": ["totalSlos", "totalMonitors"],
                    "signals": ["openSecurityCases", "openDataObservabilityIssues"]
                })
                .to_string(),
            ))?;
        let resp = app.oneshot(req).await?;
        assert_eq!(resp.status(), StatusCode::OK);
        let body: Value = serde_json::from_slice(&resp.into_body().collect().await?.to_bytes())?;
        assert_eq!(body["ongoingMaintenance"]["count"], json!(1));
        assert_eq!(body["slosNeedingAttention"]["count"], json!(1));
        assert_eq!(body["totalSlos"], json!(1));
        assert_eq!(body["openSecurityCases"]["count"], json!(1));
        Ok(())
    }

    #[tokio::test]
    async fn live_pg_home_overview_covers_alerts_incidents_monitors_and_error_guards(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        let alert_state_id = Uuid::new_v4();
        let alert_sev_id = Uuid::new_v4();
        let alert_id = Uuid::new_v4();
        let inc_state_id = Uuid::new_v4();
        let inc_sev_id = Uuid::new_v4();
        let inc_id = Uuid::new_v4();
        let mon_status_down_id = Uuid::new_v4();
        let mon_id = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, 'Home Live', $2, NOW(), NOW())"#,
        )
        .bind(project_id)
        .bind(format!("home-live-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isResolvedState", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Triggered', '#ff0000', 1, true, false, NOW(), NOW())"#,
        )
        .bind(alert_state_id)
        .bind(project_id)
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Critical', $3, '#ff0000', 1, NOW(), NOW())"#,
        )
        .bind(alert_sev_id)
        .bind(project_id)
        .bind(format!("crit-{}", alert_sev_id.simple()))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'CPU Spike', $3, $4, NOW(), NOW())"#,
        )
        .bind(alert_id)
        .bind(project_id)
        .bind(alert_state_id)
        .bind(alert_sev_id)
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Investigating', $3, '#ff0000', 1, true, false, NOW(), NOW())"#,
        )
        .bind(inc_state_id)
        .bind(project_id)
        .bind(format!("inv-{}", inc_state_id.simple()))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Sev1', $3, '#ff0000', 1, NOW(), NOW())"#,
        )
        .bind(inc_sev_id)
        .bind(project_id)
        .bind(format!("sev1-{}", inc_sev_id.simple()))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "declaredAt", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Checkout Down', $3, $4, $5, NOW(), NOW(), NOW())"#,
        )
        .bind(inc_id)
        .bind(project_id)
        .bind(format!("inc-{}", inc_id.simple()))
        .bind(inc_state_id)
        .bind(inc_sev_id)
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState", "isOfflineState", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Offline', $3, '#ff0000', 5, false, true, NOW(), NOW())"#,
        )
        .bind(mon_status_down_id)
        .bind(project_id)
        .bind(format!("off-{}", mon_status_down_id.simple()))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'API Monitor', $3, 'Website', $4, NOW(), NOW())"#,
        )
        .bind(mon_id)
        .bind(project_id)
        .bind(format!("mon-{}", mon_id.simple()))
        .bind(mon_status_down_id)
        .execute(&pool)
        .await?;

        let cfg = crate::state::PlatformConfig::default();
        let pg_store = Arc::new(crate::pg_store::PgPlatformStore::new(pool.clone(), &cfg));
        let in_mem = PlatformDomainState::in_memory();
        let state = Arc::new(PlatformDomainState::with_components(
            cfg,
            pg_store,
            in_mem.data_source_executor.clone(),
            in_mem.oauth_provider.clone(),
        ));

        let resolver = Arc::new(InMemoryAuthResolver::default());
        resolver.add_project(ProjectAuthState {
            project_id: project_id.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        resolver.set_user_tenant_permissions(
            user_id.to_string(),
            project_id.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        let tok = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: user_id.to_string(),
            session_id: None,
            is_master_admin: false,
            exp: None,
        })?;
        let app = build_api_router(state, PlatformAuth::new(resolver as Arc<dyn AuthResolver>));

        // 1. Unknown part rejected with 400
        let bad_req = Request::builder()
            .method(Method::POST)
            .uri("/api/dashboard/home-overview")
            .header(header::AUTHORIZATION, format!("Bearer {tok}"))
            .header("tenantid", project_id.to_string())
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({ "parts": ["doesNotExist"] }).to_string()))?;
        let bad_resp = app.clone().oneshot(bad_req).await?;
        assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);

        // 2. Missing tenantid rejected with 400
        let no_tenant_req = Request::builder()
            .method(Method::POST)
            .uri("/api/dashboard/home-overview")
            .header(header::AUTHORIZATION, format!("Bearer {tok}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({ "parts": ["activeAlerts"] }).to_string()))?;
        let no_tenant_resp = app.clone().oneshot(no_tenant_req).await?;
        assert_eq!(no_tenant_resp.status(), StatusCode::BAD_REQUEST);

        // 3. Valid live PG request reading activeIncidents, activeAlerts, notOperationalMonitors, totals, and signals
        let ok_req = Request::builder()
            .method(Method::POST)
            .uri("/api/dashboard/home-overview")
            .header(header::AUTHORIZATION, format!("Bearer {tok}"))
            .header("tenantid", project_id.to_string())
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({
                    "parts": ["activeIncidents", "activeAlerts", "notOperationalMonitors", "ongoingMaintenance", "slosNeedingAttention"],
                    "totals": ["totalMonitors", "totalSlos"],
                    "signals": ["openSecurityCases", "openDataObservabilityIssues"]
                })
                .to_string(),
            ))?;
        let ok_resp = app.oneshot(ok_req).await?;
        assert_eq!(ok_resp.status(), StatusCode::OK);
        let body: Value = serde_json::from_slice(&ok_resp.into_body().collect().await?.to_bytes())?;
        assert_eq!(body["activeIncidents"]["count"], json!(1));
        assert_eq!(body["activeAlerts"]["count"], json!(1));
        assert_eq!(body["notOperationalMonitors"]["count"], json!(1));
        assert_eq!(body["totalMonitors"], json!(1));

        // Cleanup
        let _ = sqlx::query(r#"DELETE FROM "Monitor" WHERE "_id" = $1"#)
            .bind(mon_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query(r#"DELETE FROM "MonitorStatus" WHERE "_id" = $1"#)
            .bind(mon_status_down_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query(r#"DELETE FROM "Incident" WHERE "_id" = $1"#)
            .bind(inc_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query(r#"DELETE FROM "IncidentSeverity" WHERE "_id" = $1"#)
            .bind(inc_sev_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query(r#"DELETE FROM "IncidentState" WHERE "_id" = $1"#)
            .bind(inc_state_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query(r#"DELETE FROM "Alert" WHERE "_id" = $1"#)
            .bind(alert_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query(r#"DELETE FROM "AlertSeverity" WHERE "_id" = $1"#)
            .bind(alert_sev_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query(r#"DELETE FROM "AlertState" WHERE "_id" = $1"#)
            .bind(alert_state_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query(r#"DELETE FROM "Project" WHERE "_id" = $1"#)
            .bind(project_id)
            .execute(&pool)
            .await;
        Ok(())
    }
}
