//! Companion project routers (ProjectCanSendAPI, ProjectProductsAPI, etc.).

use super::*;
use crate::files_settings::is_channel_failing;
use ou_db_pg::metadata::SCHEMA_TABLE_BILLING_GATES;

// ============================================================================
// Companion Project Routers (`ProjectCanSendAPI`, `ProjectProductsAPI`, ...)
// ============================================================================

/// The primary record table each product counts to know its minimum billing plan
/// (`ProjectProductsService.PRODUCT_RECORD_MODELS`).
const PRODUCT_RECORD_TABLES: &[(ProductKey, &str)] = &[
    (ProductKey::Monitors, "Monitor"),
    (ProductKey::Incidents, "Incident"),
    (ProductKey::Alerts, "Alert"),
    (ProductKey::OnCall, "OnCallDutyPolicy"),
    (ProductKey::StatusPages, "StatusPage"),
    (ProductKey::ScheduledMaintenance, "ScheduledMaintenance"),
    (ProductKey::Slos, "ServiceLevelObjective"),
    (ProductKey::AIInsights, "AIInsight"),
    (ProductKey::Code, "CodeRepository"),
    (ProductKey::Services, "Service"),
    (ProductKey::Databases, "DatabaseServer"),
    (ProductKey::Queues, "MessageQueue"),
    (ProductKey::Rum, "RumApplication"),
    (ProductKey::Hosts, "Host"),
    (ProductKey::Kubernetes, "KubernetesCluster"),
    (ProductKey::Docker, "DockerHost"),
    (ProductKey::DockerSwarm, "DockerSwarmCluster"),
    (ProductKey::Podman, "PodmanHost"),
    (ProductKey::Proxmox, "ProxmoxCluster"),
    (ProductKey::OpenStack, "OpenStackCloud"),
    (ProductKey::VMware, "VMwareVCenter"),
    (ProductKey::Ceph, "CephCluster"),
    (ProductKey::StorageArrays, "StorageArray"),
    (ProductKey::Network, "NetworkDevice"),
    (ProductKey::IoT, "IoTFleet"),
    (ProductKey::XcpNg, "XcpNgPool"),
    (ProductKey::Cloud, "CloudConnection"),
    (ProductKey::Serverless, "ServerlessFunction"),
    (ProductKey::Dashboards, "Dashboard"),
    (ProductKey::Workflows, "Workflow"),
    (ProductKey::Runbooks, "Runbook"),
    (ProductKey::Forms, "Form"),
];

pub(super) fn server_health_channel_failing(health: Option<&Value>, channel: &str) -> bool {
    is_channel_failing(
        health
            .and_then(|h| h.get(channel))
            .and_then(Value::as_object),
    )
}

#[derive(Debug, Clone, Copy)]
enum ProjectTwilioKind {
    Sms,
    Call,
}

struct ProjectTwilioConfigRow {
    provider_type: String,
    account_sid: String,
    auth_token: String,
    primary_phone: String,
    sms_phones: String,
    used_for: String,
    is_project_default: bool,
    is_default_sms: bool,
    is_default_calls: bool,
    sending_health: Option<Value>,
}

fn has_phone_entry(raw: &str) -> bool {
    raw.split([',', '\n', ';'])
        .any(|entry| !entry.trim().is_empty())
}

fn twilio_config_usable_for_kind(row: &ProjectTwilioConfigRow, kind: ProjectTwilioKind) -> bool {
    if !row.provider_type.trim().is_empty()
        && !row.provider_type.trim().eq_ignore_ascii_case("Twilio")
    {
        return false;
    }
    if row.account_sid.trim().is_empty() || row.auth_token.trim().is_empty() {
        return false;
    }
    let used_for = match row.used_for.trim() {
        "SMS only" => "SMS only",
        "Calls only" => "Calls only",
        _ => "Calls and SMS",
    };
    let has_primary = !row.primary_phone.trim().is_empty();
    let has_sms_list = has_phone_entry(&row.sms_phones);
    if used_for == "SMS only" {
        if !has_sms_list {
            return false;
        }
        return matches!(kind, ProjectTwilioKind::Sms);
    }
    if !has_primary {
        return false;
    }
    match kind {
        ProjectTwilioKind::Sms => used_for != "Calls only",
        ProjectTwilioKind::Call => true,
    }
}

fn project_twilio_health_failing(health: Option<&Value>, kind: ProjectTwilioKind) -> bool {
    let kind_part = match kind {
        ProjectTwilioKind::Sms => "sms",
        ProjectTwilioKind::Call => "call",
    };
    let part_failing = |part: &str| {
        health
            .and_then(|h| h.get(part))
            .and_then(Value::as_object)
            .and_then(|obj| obj.get("failingSince"))
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
    };
    part_failing("account") || part_failing(kind_part)
}

/// Evaluates Node's `ProjectCallSMSConfigService.getProjectDefaultTwilioConfigHealth` for
/// SMS and Call: `Some(true)` if the project's default Twilio config is usable and not failing,
/// `Some(false)` if it is failing (never falling back to the server's channels), or `None` when
/// no usable default Twilio config exists for that kind (so the server's channel answers).
async fn read_project_default_twilio_can_send(
    pool: &PgPool,
    project_id: &str,
) -> (Option<bool>, Option<bool>) {
    let Ok(pid) = Uuid::parse_str(project_id) else {
        return (None, None);
    };
    let Ok(rows) = sqlx::query(
        r#"SELECT "providerType", "twilioAccountSID", "twilioAuthToken",
                  "twilioPrimaryPhoneNumber", "twilioSmsPhoneNumbers", "usedFor",
                  "isProjectDefault", "isProjectDefaultForSms", "isProjectDefaultForCalls",
                  "sendingHealth"
           FROM "ProjectCallSMSConfig"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND ("isProjectDefault" = true
                  OR "isProjectDefaultForSms" = true
                  OR "isProjectDefaultForCalls" = true)
           ORDER BY "createdAt" ASC"#,
    )
    .bind(pid)
    .fetch_all(pool)
    .await
    else {
        return (None, None);
    };

    let parsed: Vec<ProjectTwilioConfigRow> = rows
        .into_iter()
        .map(|row| ProjectTwilioConfigRow {
            provider_type: row
                .try_get::<Option<String>, _>("providerType")
                .ok()
                .flatten()
                .unwrap_or_default(),
            account_sid: row
                .try_get::<Option<String>, _>("twilioAccountSID")
                .ok()
                .flatten()
                .unwrap_or_default(),
            auth_token: row
                .try_get::<Option<String>, _>("twilioAuthToken")
                .ok()
                .flatten()
                .unwrap_or_default(),
            primary_phone: row
                .try_get::<Option<String>, _>("twilioPrimaryPhoneNumber")
                .ok()
                .flatten()
                .unwrap_or_default(),
            sms_phones: row
                .try_get::<Option<String>, _>("twilioSmsPhoneNumbers")
                .ok()
                .flatten()
                .unwrap_or_default(),
            used_for: row
                .try_get::<Option<String>, _>("usedFor")
                .ok()
                .flatten()
                .unwrap_or_default(),
            is_project_default: row
                .try_get::<Option<bool>, _>("isProjectDefault")
                .ok()
                .flatten()
                .unwrap_or(false),
            is_default_sms: row
                .try_get::<Option<bool>, _>("isProjectDefaultForSms")
                .ok()
                .flatten()
                .unwrap_or(false),
            is_default_calls: row
                .try_get::<Option<bool>, _>("isProjectDefaultForCalls")
                .ok()
                .flatten()
                .unwrap_or(false),
            sending_health: row
                .try_get::<Option<Value>, _>("sendingHealth")
                .ok()
                .flatten(),
        })
        .collect();

    let eval_kind = |kind: ProjectTwilioKind| -> Option<bool> {
        let chosen = parsed
            .iter()
            .find(|r| match kind {
                ProjectTwilioKind::Sms => r.is_default_sms,
                ProjectTwilioKind::Call => r.is_default_calls,
            })
            .or_else(|| parsed.iter().find(|r| r.is_project_default))?;
        if !twilio_config_usable_for_kind(chosen, kind) {
            return None;
        }
        Some(!project_twilio_health_failing(
            chosen.sending_health.as_ref(),
            kind,
        ))
    };

    (
        eval_kind(ProjectTwilioKind::Sms),
        eval_kind(ProjectTwilioKind::Call),
    )
}

pub(super) async fn project_can_send(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_member(&props, &project_id)?;
    let project = require_project(&state, &project_id).await?;
    let (server_email, server_sms, server_call) = if state.config.billing_enabled {
        (true, true, true)
    } else {
        let global = state.store.get_global_config().await?;
        let email = global.email_configured
            && global.email_set_up_problem.is_none()
            && !server_health_channel_failing(global.server_sending_health.as_ref(), "email");
        let sms = global.twilio_configured
            && global.sms_set_up_problem.is_none()
            && !server_health_channel_failing(global.server_sending_health.as_ref(), "sms");
        let call = global.twilio_configured
            && global.call_set_up_problem.is_none()
            && !server_health_channel_failing(global.server_sending_health.as_ref(), "call");
        (email, sms, call)
    };
    let (sms, call) = if let Some(pool) = state.store.pg_pool() {
        let (default_sms, default_call) =
            read_project_default_twilio_can_send(pool, &project_id).await;
        (
            default_sms.unwrap_or(server_sms),
            default_call.unwrap_or(server_call),
        )
    } else if state.config.billing_enabled {
        (true, true)
    } else {
        (
            project.project_twilio_can_send_sms || server_sms,
            project.project_twilio_can_send_call || server_call,
        )
    };
    Ok(no_cache_json(json!({
        "email": server_email,
        "sms": sms,
        "call": call,
    })))
}

async fn resolve_project_billing_plan_name(
    state: &CoreDomainState,
    project: &ProjectRecord,
) -> Option<String> {
    if !state.config.billing_enabled {
        return None;
    }
    if let Some(pool) = state.store.pg_pool() {
        if let Ok(pid) = Uuid::parse_str(&project.id) {
            if let Ok(Some(row)) = sqlx::query(
                r#"SELECT "planName", "paymentProviderPlanId"
                   FROM "Project"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(pid)
            .fetch_optional(pool)
            .await
            {
                let plan_name = row
                    .try_get::<Option<String>, _>("planName")
                    .ok()
                    .flatten()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                if plan_name.is_some() {
                    return plan_name;
                }
                let plan_id = row
                    .try_get::<Option<String>, _>("paymentProviderPlanId")
                    .ok()
                    .flatten()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                return plan_id
                    .as_deref()
                    .and_then(|id| state.subscription_plans.by_id(id))
                    .map(|plan| plan.name().to_string());
            }
        }
    }
    project
        .payment_provider_plan_id
        .as_deref()
        .and_then(|id| state.subscription_plans.by_id(id))
        .map(|plan| plan.name().to_string())
        .or_else(|| Some(project.plan.as_str().to_string()))
}

/// Computes `neededPlans` (`ProjectProductsService.getNeededPlans`): the minimum plan
/// required to create records for each product that the project's current plan does not cover.
async fn compute_needed_plans(
    state: &CoreDomainState,
    project: &ProjectRecord,
) -> Map<String, Value> {
    let mut needed = Map::new();
    let Some(current_plan_name) = resolve_project_billing_plan_name(state, project).await else {
        return needed;
    };
    for &(product, table_name) in PRODUCT_RECORD_TABLES {
        let Some((_, gate, _)) = SCHEMA_TABLE_BILLING_GATES
            .iter()
            .find(|(tbl, _, _)| *tbl == table_name)
        else {
            continue;
        };
        let Some(create_plan) = gate.create else {
            continue;
        };
        if matches!(
            state
                .subscription_plans
                .is_feature_accessible_on_current_plan(create_plan.as_str(), &current_plan_name),
            Ok(false)
        ) {
            needed.insert(product.as_str().to_string(), json!(create_plan.as_str()));
        }
    }
    needed
}

pub(super) fn preset_shown_products(preset: &str) -> Option<&'static [&'static str]> {
    match preset {
        "uptime-and-status-pages" => Some(&[
            "monitors",
            "incidents",
            "on-call",
            "status-pages",
            "scheduled-maintenance",
        ]),
        "incident-and-on-call" => Some(&[
            "monitors",
            "incidents",
            "alerts",
            "on-call",
            "status-pages",
            "scheduled-maintenance",
            "slos",
            "workflows",
            "runbooks",
            "forms",
        ]),
        "full-stack-observability" => Some(&[
            "monitors",
            "incidents",
            "alerts",
            "on-call",
            "status-pages",
            "scheduled-maintenance",
            "slos",
            "logs",
            "metrics",
            "traces",
            "profiles",
            "exceptions",
            "llm",
            "topology",
            "ai-chat",
            "ai-insights",
            "services",
            "databases",
            "queues",
            "rum",
            "dashboards",
            "workflows",
        ]),
        "infrastructure-and-cloud" => Some(&[
            "monitors",
            "incidents",
            "alerts",
            "on-call",
            "status-pages",
            "scheduled-maintenance",
            "slos",
            "metrics",
            "topology",
            "inventory",
            "hosts",
            "kubernetes",
            "docker",
            "docker-swarm",
            "podman",
            "proxmox",
            "openstack",
            "vmware",
            "xcp-ng",
            "ceph",
            "storage-arrays",
            "network",
            "iot",
            "cloud",
            "app-platforms",
            "serverless",
            "dashboards",
        ]),
        "security-and-data" => Some(&[
            "monitors",
            "incidents",
            "alerts",
            "on-call",
            "logs",
            "data-observability",
            "security-events",
            "data-security",
            "inventory",
            "databases",
            "cloud",
            "dashboards",
            "workflows",
            "runbooks",
        ]),
        "everything" => Some(&[]),
        _ => None,
    }
}

pub(crate) fn compute_server_products_off(
    state: &CoreDomainState,
    global: &crate::state::GlobalConfigState,
) -> BTreeMap<ProductKey, ServerProductOffReason> {
    let settings = global.saved_server_products();
    let starting = parse_server_products_starting_value(&state.server_products_env);
    server_products_off(
        settings.as_ref(),
        &starting.off,
        state.disable_telemetry_ingestion,
    )
}

pub(super) fn parse_project_product_settings(
    project: &ProjectRecord,
) -> (Vec<ProductKey>, Vec<ProductKey>, Option<&'static str>) {
    let Some(raw) = project
        .product_settings_raw
        .as_ref()
        .and_then(Value::as_object)
    else {
        return (Vec::new(), Vec::new(), None);
    };
    let chosen_by = raw.get("chosenBy").and_then(Value::as_str);
    if chosen_by == Some("goals") {
        return (Vec::new(), Vec::new(), None);
    }
    let hidden_set: HashSet<ProductKey> = raw
        .get("hidden")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter_map(ProductKey::parse)
                .filter(|k| k.is_switchable())
                .collect()
        })
        .unwrap_or_default();
    let hidden: Vec<ProductKey> = ProductKey::ALL
        .iter()
        .copied()
        .filter(|k| hidden_set.contains(k))
        .collect();
    let kept_set: HashSet<ProductKey> = raw
        .get("keptHiddenWithData")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter_map(ProductKey::parse)
                .filter(|k| hidden_set.contains(k))
                .collect()
        })
        .unwrap_or_default();
    let kept: Vec<ProductKey> = ProductKey::ALL
        .iter()
        .copied()
        .filter(|k| kept_set.contains(k))
        .collect();
    let chosen = if chosen_by == Some("member") {
        Some("member")
    } else {
        None
    };
    (hidden, kept, chosen)
}

pub(super) fn build_product_settings_json(
    hidden: &[ProductKey],
    kept_hidden_with_data: &[ProductKey],
    user_id: &str,
    now_ms: i64,
) -> Value {
    let changed_at = Utc
        .timestamp_millis_opt(now_ms)
        .single()
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(SecondsFormat::Millis, true);
    json!({
        "hidden": hidden.iter().map(|k| k.as_str()).collect::<Vec<_>>(),
        "keptHiddenWithData": kept_hidden_with_data.iter().map(|k| k.as_str()).collect::<Vec<_>>(),
        "chosenBy": "member",
        "changedAt": changed_at,
        "changedByUserId": user_id,
    })
}

pub(super) async fn build_project_products_answer(
    state: &CoreDomainState,
    props: &ou_db_pg::InteractionProps,
    project_id: &str,
    user_id: &str,
) -> Result<Value, DomainError> {
    let project = require_project(state, project_id).await?;
    let global = state.store.get_global_config().await?;
    let off_map = compute_server_products_off(state, &global);
    let (hidden, kept_hidden_with_data, chosen_by) = parse_project_product_settings(&project);

    let pinned: Vec<String> = project
        .user_pinned_products
        .get(&user_id.to_ascii_lowercase())
        .map(|list| {
            let mut seen = HashSet::new();
            list.iter()
                .filter_map(|k| ProductKey::parse(k))
                .filter(|k| seen.insert(*k))
                .take(5)
                .map(|k| k.as_str().to_string())
                .collect()
        })
        .unwrap_or_default();

    let usage_map = state
        .store
        .get_project_product_usage(project_id)
        .await
        .unwrap_or_default();
    let mut usage_json = Map::new();
    for key in ProductKey::ALL {
        if usage_map.get(key.as_str()) == Some(&true) {
            usage_json.insert(key.as_str().to_string(), json!("in-use"));
        }
    }

    let can_choose =
        props.is_master_admin || holds_any_of(props, project_id, CHOOSE_PRODUCTS_PERMISSIONS);

    let hidden_with_data: Vec<&str> = if can_choose {
        hidden
            .iter()
            .filter(|k| {
                usage_map.get(k.as_str()) == Some(&true) && !kept_hidden_with_data.contains(k)
            })
            .map(|k| k.as_str())
            .collect()
    } else {
        Vec::new()
    };

    let mut off_json = Map::new();
    for (product, reason) in &off_map {
        off_json.insert(product.as_str().to_string(), json!(reason.as_str()));
    }

    let needed_plans = compute_needed_plans(state, &project).await;

    Ok(json!({
        "hidden": hidden.iter().map(|k| k.as_str()).collect::<Vec<_>>(),
        "chosenBy": chosen_by,
        "pinned": pinned,
        "usage": usage_json,
        "neededPlans": Value::Object(needed_plans),
        "canChooseProducts": can_choose,
        "hiddenWithData": hidden_with_data,
        "offOnServer": off_json,
    }))
}

pub(super) async fn get_project_products(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    let uid = assert_authenticated_project_member(&props, &project_id)?;
    let answer = build_project_products_answer(&state, &props, &project_id, &uid).await?;
    Ok(Json(answer))
}

pub(super) async fn update_project_products_visibility(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    let uid = assert_authenticated_project_member(&props, &project_id)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        CHOOSE_PRODUCTS_PERMISSIONS,
        "Only someone who may edit the project can choose the products it shows.",
    )?;

    let global = state.store.get_global_config().await?;
    let off_map = compute_server_products_off(&state, &global);
    let mut project = require_project(&state, &project_id).await?;
    let (current_hidden, current_kept, _) = parse_project_product_settings(&project);
    let usage_map = state
        .store
        .get_project_product_usage(&project_id)
        .await
        .unwrap_or_default();

    let assert_not_off = |product: ProductKey| -> Result<(), DomainError> {
        if let Some(&reason) = off_map.get(&product) {
            return Err(DomainError::BadData(product_off_message(OffProduct {
                product,
                reason,
            })));
        }
        Ok(())
    };

    let (next_hidden, next_kept): (Vec<ProductKey>, Vec<ProductKey>) = if payload.get("showAll")
        == Some(&Value::Bool(true))
    {
        (Vec::new(), Vec::new())
    } else if let Some(preset_val) = payload.get("preset") {
        let preset_str = preset_val.as_str().ok_or_else(|| {
            DomainError::BadData("Choose one of the workspace presets.".to_string())
        })?;
        let shown = preset_shown_products(preset_str).ok_or_else(|| {
            DomainError::BadData("Choose one of the workspace presets.".to_string())
        })?;
        if preset_str == "everything" {
            (Vec::new(), Vec::new())
        } else {
            let shown_set: HashSet<&str> = shown.iter().copied().collect();
            let hidden: Vec<ProductKey> = ProductKey::ALL
                .iter()
                .copied()
                .filter(|k| k.is_switchable() && !shown_set.contains(k.as_str()))
                .collect();
            let kept: Vec<ProductKey> = hidden
                .iter()
                .copied()
                .filter(|k| usage_map.get(k.as_str()) == Some(&true))
                .collect();
            (hidden, kept)
        }
    } else if let Some(hidden_val) = payload.get("hidden") {
        let arr = hidden_val.as_array().ok_or_else(|| {
            DomainError::BadData("Send hidden as a list of products, by their keys.".to_string())
        })?;
        let mut seen = HashSet::new();
        for item in arr {
            let Some(s) = item.as_str() else {
                return Err(DomainError::BadData(
                    "Choose known products, by their keys, such as logs or status-pages."
                        .to_string(),
                ));
            };
            let Some(k) = ProductKey::parse(s) else {
                return Err(DomainError::BadData(
                    "Choose known products, by their keys, such as logs or status-pages."
                        .to_string(),
                ));
            };
            if !k.is_switchable() {
                return Err(DomainError::BadData(
                    "Users, Teams and Project Settings are always shown.".to_string(),
                ));
            }
            seen.insert(k);
        }
        let hidden: Vec<ProductKey> = ProductKey::ALL
            .iter()
            .copied()
            .filter(|k| seen.contains(k))
            .collect();
        let kept: Vec<ProductKey> = hidden
            .iter()
            .copied()
            .filter(|k| usage_map.get(k.as_str()) == Some(&true))
            .collect();
        (hidden, kept)
    } else if let Some(products_val) = payload.get("products") {
        let arr = products_val
                .as_array()
                .filter(|a| !a.is_empty())
                .ok_or_else(|| {
                    DomainError::BadData(
                        "Send a non-empty list of products, by their keys, such as logs or status-pages."
                            .to_string(),
                    )
                })?;
        let is_shown = payload
            .get("isShown")
            .and_then(Value::as_bool)
            .ok_or_else(|| {
                DomainError::BadData(
                    "Say whether to show the products: isShown must be true or false.".to_string(),
                )
            })?;
        let mut batch = Vec::new();
        for item in arr {
            let Some(s) = item.as_str() else {
                return Err(DomainError::BadData(
                    "Choose known products, by their keys, such as logs or status-pages."
                        .to_string(),
                ));
            };
            let Some(k) = ProductKey::parse(s) else {
                return Err(DomainError::BadData(
                    "Choose known products, by their keys, such as logs or status-pages."
                        .to_string(),
                ));
            };
            if !k.is_switchable() {
                return Err(DomainError::BadData(
                    "Users, Teams and Project Settings are always shown.".to_string(),
                ));
            }
            if is_shown {
                assert_not_off(k)?;
            }
            batch.push(k);
        }
        let mut hidden_set: HashSet<ProductKey> = current_hidden.into_iter().collect();
        let mut kept_set: HashSet<ProductKey> = current_kept.into_iter().collect();
        for k in batch {
            if is_shown {
                hidden_set.remove(&k);
                kept_set.remove(&k);
            } else {
                hidden_set.insert(k);
                if usage_map.get(k.as_str()) == Some(&true) {
                    kept_set.insert(k);
                }
            }
        }
        let hidden: Vec<ProductKey> = ProductKey::ALL
            .iter()
            .copied()
            .filter(|k| hidden_set.contains(k))
            .collect();
        let kept: Vec<ProductKey> = ProductKey::ALL
            .iter()
            .copied()
            .filter(|k| kept_set.contains(k) && hidden_set.contains(k))
            .collect();
        (hidden, kept)
    } else {
        let product = payload
            .get("product")
            .and_then(Value::as_str)
            .and_then(ProductKey::parse)
            .ok_or_else(|| {
                DomainError::BadData(
                    "Choose one of the products, by its key, such as logs or status-pages."
                        .to_string(),
                )
            })?;
        let is_shown = payload
            .get("isShown")
            .and_then(Value::as_bool)
            .ok_or_else(|| {
                DomainError::BadData(
                    "Say whether to show the product: isShown must be true or false.".to_string(),
                )
            })?;
        if !product.is_switchable() {
            return Err(DomainError::BadData(
                "Users, Teams and Project Settings are always shown.".to_string(),
            ));
        }
        if is_shown {
            assert_not_off(product)?;
        }
        let mut hidden_set: HashSet<ProductKey> = current_hidden.into_iter().collect();
        let mut kept_set: HashSet<ProductKey> = current_kept.into_iter().collect();
        if is_shown {
            hidden_set.remove(&product);
            kept_set.remove(&product);
        } else {
            hidden_set.insert(product);
            if usage_map.get(product.as_str()) == Some(&true) {
                kept_set.insert(product);
            }
        }
        let hidden: Vec<ProductKey> = ProductKey::ALL
            .iter()
            .copied()
            .filter(|k| hidden_set.contains(k))
            .collect();
        let kept: Vec<ProductKey> = ProductKey::ALL
            .iter()
            .copied()
            .filter(|k| kept_set.contains(k) && hidden_set.contains(k))
            .collect();
        (hidden, kept)
    };

    let settings_json = build_product_settings_json(&next_hidden, &next_kept, &uid, state.now_ms());
    if let Some(pool) = state.store.pg_pool() {
        let pid_uuid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
        sqlx::query(
            r#"UPDATE "Project"
               SET "productSettings" = $2, "version" = "version" + 1, "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pid_uuid)
        .bind(&settings_json)
        .execute(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
    } else {
        project.visible_products = crate::pg_store::visible_products_of(Some(&settings_json));
        project.product_settings_raw = Some(settings_json);
        state.store.upsert_project(project).await?;
    }

    let answer = build_project_products_answer(&state, &props, &project_id, &uid).await?;
    Ok(Json(answer))
}

pub(super) async fn update_project_products_pins(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    let uid = assert_authenticated_project_member(&props, &project_id)?;

    let raw_pins = payload
        .get("pinned")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            DomainError::BadData("Send pinned as a list of product keys.".to_string())
        })?;
    let mut pins: Vec<ProductKey> = Vec::new();
    let mut seen = HashSet::new();
    for item in raw_pins {
        let Some(s) = item.as_str() else {
            return Err(DomainError::BadData(
                "Choose known products to pin, by their keys.".to_string(),
            ));
        };
        let Some(key) = ProductKey::parse(s) else {
            return Err(DomainError::BadData(
                "Choose known products to pin, by their keys.".to_string(),
            ));
        };
        if seen.insert(key) {
            pins.push(key);
        }
    }
    if pins.len() > 5 {
        return Err(DomainError::BadData(
            "You can pin at most 5 products.".to_string(),
        ));
    }

    let global = state.store.get_global_config().await?;
    let off_map = compute_server_products_off(&state, &global);
    let mut project = require_project(&state, &project_id).await?;
    let before: Vec<ProductKey> = project
        .user_pinned_products
        .get(&uid.to_ascii_lowercase())
        .map(|l| l.iter().filter_map(|s| ProductKey::parse(s)).collect())
        .unwrap_or_default();
    for &pin in &pins {
        if !before.contains(&pin) {
            if let Some(&reason) = off_map.get(&pin) {
                return Err(DomainError::BadData(product_off_message(OffProduct {
                    product: pin,
                    reason,
                })));
            }
        }
    }
    let pin_strings: Vec<String> = pins.iter().map(|k| k.as_str().to_string()).collect();
    if let Some(pool) = state.store.pg_pool() {
        let (pid_uuid, uid_uuid) = (
            Uuid::parse_str(&project_id)
                .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?,
            Uuid::parse_str(&uid)
                .map_err(|_| DomainError::BadData("Invalid user ID.".to_string()))?,
        );
        // Narrow write: touch ONLY ProjectUserPreference, never Project (`#14486` Finding 7).
        sqlx::query(
            r#"INSERT INTO "ProjectUserPreference" ("projectId", "userId", "pinnedProducts", "version")
               VALUES ($1, $2, $3, 1)
               ON CONFLICT ("projectId", "userId") DO UPDATE SET
                 "pinnedProducts" = EXCLUDED."pinnedProducts",
                 "updatedAt" = now(),
                 "version" = "ProjectUserPreference"."version" + 1
               WHERE "ProjectUserPreference"."pinnedProducts" IS DISTINCT FROM EXCLUDED."pinnedProducts""#,
        )
        .bind(pid_uuid)
        .bind(uid_uuid)
        .bind(json!(pin_strings))
        .execute(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
    } else {
        project
            .user_pinned_products
            .insert(uid.to_ascii_lowercase(), pin_strings);
        state.store.upsert_project(project).await?;
    }

    let answer = build_project_products_answer(&state, &props, &project_id, &uid).await?;
    Ok(Json(answer))
}

pub(super) async fn list_project_sso(
    State(state): State<Arc<CoreDomainState>>,
    Path(project_id_raw): Path<String>,
) -> Result<Json<Value>, DomainError> {
    let project_id = parse_uuid(&project_id_raw, "Invalid project ID.")?;
    let project = state.store.get_project(&project_id).await?;
    Ok(Json(sign_in_provider_listing(
        project.as_ref().map_or(&[], |p| p.sso_providers.as_slice()),
    )))
}

pub(super) async fn list_project_oidc(
    State(state): State<Arc<CoreDomainState>>,
    Path(project_id_raw): Path<String>,
) -> Result<Json<Value>, DomainError> {
    let project_id = parse_uuid(&project_id_raw, "Invalid project ID.")?;
    let project = state.store.get_project(&project_id).await?;
    Ok(Json(sign_in_provider_listing(
        project
            .as_ref()
            .map_or(&[], |p| p.oidc_providers.as_slice()),
    )))
}

/// What the sign-in page may know of a project's SSO or OIDC providers,
/// asked before anyone has signed in: the enabled ones, each by its id, name
/// and description only (Node's ProjectSsoAPI / ProjectOidcAPI select those
/// three where `isEnabled`), never the rest of the configuration - an OIDC
/// provider's client secret, say. A project that does not exist has none,
/// as in Node, rather than telling an anonymous caller which ids are taken.
pub(super) fn sign_in_provider_listing(providers: &[Value]) -> Value {
    let listed: Vec<Value> = providers
        .iter()
        .filter(|p| p.get("isEnabled").and_then(Value::as_bool) == Some(true))
        .map(|p| {
            json!({
                "_id": p.get("_id").or_else(|| p.get("id")).cloned().unwrap_or(Value::Null),
                "name": p.get("name").cloned().unwrap_or(Value::Null),
                "description": p.get("description").cloned().unwrap_or(Value::Null),
            })
        })
        .collect();
    json!({
        "data": listed,
        "count": listed.len(),
    })
}

pub(super) const MEMBER_ONBOARDING_EDIT_PERMISSIONS: &[&str] =
    &["ProjectOwner", "ProjectAdmin", "EditProject"];
pub(super) const MEMBER_ONBOARDING_TITLE_MAX_LENGTH: usize = 120;
pub(super) const MEMBER_ONBOARDING_INSTRUCTIONS_MAX_LENGTH: usize = 8_000;
pub(super) const MEMBER_ONBOARDING_EDIT_DENIED_MESSAGE: &str = "Only a Project Owner, Project Admin, or someone with Edit Project permission can change member onboarding settings.";
pub(super) const MEMBER_ONBOARDING_INVALID_STEP_MODE_MESSAGE: &str =
    "Each onboarding step must be set to Required, Optional, or Off.";
pub(super) const MEMBER_ONBOARDING_TITLE_TOO_LONG_MESSAGE: &str =
    "The instructions heading can be at most 120 characters.";
pub(super) const MEMBER_ONBOARDING_TITLE_HTML_MESSAGE: &str =
    "The instructions heading is plain text and cannot contain < or >.";
pub(super) const MEMBER_ONBOARDING_TITLE_CONTROL_MESSAGE: &str =
    "The instructions heading can hold letters, numbers, and punctuation only.";
pub(super) const MEMBER_ONBOARDING_INSTRUCTIONS_TOO_LONG_MESSAGE: &str =
    "Custom instructions can be at most 8000 characters.";
pub(super) const MEMBER_ONBOARDING_INSTRUCTIONS_HTML_MESSAGE: &str = "Custom instructions use Markdown rather than raw HTML. Remove HTML tags and use Markdown formatting or [label](https://...) links instead.";
pub(super) const MEMBER_ONBOARDING_INSTRUCTIONS_UNSAFE_LINK_MESSAGE: &str = "Links in custom instructions must start with https://, http://, or mailto:. Other link schemes are refused for security.";
pub(super) const MEMBER_ONBOARDING_INSTRUCTIONS_CONTROL_MESSAGE: &str =
    "Custom instructions can hold text, punctuation, and line breaks only.";
pub(super) const MEMBER_ONBOARDING_INSTRUCTIONS_MISSING_MESSAGE: &str = "Write custom instructions before turning on the team instructions step, or set that step to Off.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ParsedOnboardingConfig {
    pub(super) open_for_new_members_on_join: bool,
    pub(super) enabled_at: Option<String>,
    pub(super) phone_step_mode: String,
    pub(super) workspace_step_mode: String,
    pub(super) test_page_step_mode: String,
    pub(super) custom_instructions_step_mode: String,
    pub(super) custom_instructions_title: String,
    pub(super) custom_instructions_markdown: String,
}

impl Default for ParsedOnboardingConfig {
    fn default() -> Self {
        Self {
            open_for_new_members_on_join: false,
            enabled_at: None,
            phone_step_mode: "optional".to_string(),
            workspace_step_mode: "optional".to_string(),
            test_page_step_mode: "optional".to_string(),
            custom_instructions_step_mode: "off".to_string(),
            custom_instructions_title: String::new(),
            custom_instructions_markdown: String::new(),
        }
    }
}

impl ParsedOnboardingConfig {
    pub(super) fn to_json(&self) -> Value {
        json!({
            "openForNewMembersOnJoin": self.open_for_new_members_on_join,
            "enabledAt": self.enabled_at,
            "phoneStepMode": self.phone_step_mode,
            "workspaceStepMode": self.workspace_step_mode,
            "testPageStepMode": self.test_page_step_mode,
            "customInstructionsStepMode": self.custom_instructions_step_mode,
            "customInstructionsTitle": self.custom_instructions_title,
            "customInstructionsMarkdown": self.custom_instructions_markdown,
        })
    }
}

pub(super) fn is_step_mode(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|s| matches!(*s, "required" | "optional" | "off"))
}

pub(super) fn has_control_character(value: &str, allow_line_breaks: bool) -> bool {
    value.chars().any(|ch| {
        let code = ch as u32;
        if allow_line_breaks && (code == 0x0a || code == 0x09) {
            return false;
        }
        code < 0x20 || (0x7f..=0x9f).contains(&code)
    })
}

pub(super) fn normalize_instructions_markdown(value: &str) -> String {
    value
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .trim()
        .to_string()
}

pub(super) fn contains_raw_html_tag(markdown: &str) -> bool {
    let bytes = markdown.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let tail = &markdown[i..];
            let rest = &tail[1..];
            let starts_tag_or_comment = rest.starts_with("!--")
                || rest
                    .as_bytes()
                    .first()
                    .is_some_and(|b| b.is_ascii_alphabetic())
                || (rest.starts_with('/')
                    && rest
                        .as_bytes()
                        .get(1)
                        .is_some_and(|b| b.is_ascii_alphabetic()));
            if starts_tag_or_comment {
                let lower_rest = rest.to_ascii_lowercase();
                let is_safe_autolink = lower_rest.starts_with("http://")
                    || lower_rest.starts_with("https://")
                    || lower_rest.starts_with("mailto:");
                if !is_safe_autolink {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

pub(super) fn has_unsafe_markdown_link(markdown: &str) -> bool {
    let lower = markdown.to_ascii_lowercase();
    for bad_scheme in ["javascript:", "vbscript:", "data:"] {
        if lower.contains(bad_scheme) {
            return true;
        }
    }
    let is_safe_target = |raw: &str| -> bool {
        let cleaned = raw
            .trim()
            .trim_start_matches('<')
            .trim_end_matches('>')
            .trim()
            .to_ascii_lowercase();
        cleaned.starts_with("https://")
            || cleaned.starts_with("http://")
            || cleaned.starts_with("mailto:")
    };
    // Check inline links: [label](target...)
    let mut rest = markdown;
    while let Some(bracket_close) = rest.find("](") {
        let after = &rest[bracket_close + 2..];
        if let Some(paren_close) = after.find(')') {
            let inside = after[..paren_close].trim();
            let target = inside.split_whitespace().next().unwrap_or("");
            if target.is_empty() || !is_safe_target(target) {
                return true;
            }
            rest = &after[paren_close + 1..];
        } else {
            break;
        }
    }
    // Check reference link definitions: [id]: target
    for line in markdown.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with('[') {
            if let Some(colon_pos) = trimmed.find("]:") {
                let target = trimmed[colon_pos + 2..]
                    .split_whitespace()
                    .next()
                    .unwrap_or("");
                if target.is_empty() || !is_safe_target(target) {
                    return true;
                }
            }
        }
    }
    false
}

pub(super) fn validate_custom_instructions_title(value: &Value) -> Option<&'static str> {
    if value.is_null() {
        return None;
    }
    let Some(s) = value.as_str() else {
        return Some(MEMBER_ONBOARDING_TITLE_CONTROL_MESSAGE);
    };
    if s.is_empty() {
        return None;
    }
    let trimmed = s.trim();
    if trimmed.chars().count() > MEMBER_ONBOARDING_TITLE_MAX_LENGTH {
        return Some(MEMBER_ONBOARDING_TITLE_TOO_LONG_MESSAGE);
    }
    if trimmed.contains('<') || trimmed.contains('>') {
        return Some(MEMBER_ONBOARDING_TITLE_HTML_MESSAGE);
    }
    if has_control_character(trimmed, false) {
        return Some(MEMBER_ONBOARDING_TITLE_CONTROL_MESSAGE);
    }
    None
}

pub(super) fn validate_custom_instructions_markdown(value: &Value) -> Option<&'static str> {
    if value.is_null() {
        return None;
    }
    let Some(s) = value.as_str() else {
        return Some(MEMBER_ONBOARDING_INSTRUCTIONS_CONTROL_MESSAGE);
    };
    if s.is_empty() {
        return None;
    }
    let normalized = normalize_instructions_markdown(s);
    if normalized.chars().count() > MEMBER_ONBOARDING_INSTRUCTIONS_MAX_LENGTH {
        return Some(MEMBER_ONBOARDING_INSTRUCTIONS_TOO_LONG_MESSAGE);
    }
    if has_control_character(&normalized, true) {
        return Some(MEMBER_ONBOARDING_INSTRUCTIONS_CONTROL_MESSAGE);
    }
    if contains_raw_html_tag(&normalized) {
        return Some(MEMBER_ONBOARDING_INSTRUCTIONS_HTML_MESSAGE);
    }
    if has_unsafe_markdown_link(&normalized) {
        return Some(MEMBER_ONBOARDING_INSTRUCTIONS_UNSAFE_LINK_MESSAGE);
    }
    None
}

pub(super) fn parse_member_onboarding_config(raw: Option<&Value>) -> ParsedOnboardingConfig {
    let defaults = ParsedOnboardingConfig::default();
    let Some(obj) = raw.and_then(Value::as_object) else {
        return defaults;
    };
    let open = obj
        .get("openForNewMembersOnJoin")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let enabled_at = if open {
        obj.get("enabledAt")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    } else {
        None
    };
    let phone_step_mode = obj
        .get("phoneStepMode")
        .and_then(is_step_mode)
        .map(ToString::to_string)
        .unwrap_or(defaults.phone_step_mode);
    let workspace_step_mode = obj
        .get("workspaceStepMode")
        .and_then(is_step_mode)
        .map(ToString::to_string)
        .unwrap_or(defaults.workspace_step_mode);
    let test_page_step_mode = obj
        .get("testPageStepMode")
        .and_then(is_step_mode)
        .map(ToString::to_string)
        .unwrap_or(defaults.test_page_step_mode);
    let title = obj
        .get("customInstructionsTitle")
        .filter(|v| validate_custom_instructions_title(v).is_none())
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let markdown = obj
        .get("customInstructionsMarkdown")
        .filter(|v| validate_custom_instructions_markdown(v).is_none())
        .and_then(Value::as_str)
        .map(normalize_instructions_markdown)
        .unwrap_or_default();
    let raw_custom_mode = obj
        .get("customInstructionsStepMode")
        .and_then(is_step_mode)
        .map(ToString::to_string)
        .unwrap_or(defaults.custom_instructions_step_mode);
    let custom_mode = if markdown.is_empty() {
        "off".to_string()
    } else {
        raw_custom_mode
    };
    ParsedOnboardingConfig {
        open_for_new_members_on_join: open,
        enabled_at,
        phone_step_mode,
        workspace_step_mode,
        test_page_step_mode,
        custom_instructions_step_mode: custom_mode,
        custom_instructions_title: title,
        custom_instructions_markdown: markdown,
    }
}

pub(super) fn apply_member_onboarding_config_update(
    current: &ParsedOnboardingConfig,
    body: &Map<String, Value>,
    now_iso: &str,
) -> Result<ParsedOnboardingConfig, DomainError> {
    for field in [
        "phoneStepMode",
        "workspaceStepMode",
        "testPageStepMode",
        "customInstructionsStepMode",
    ] {
        if let Some(val) = body.get(field) {
            if is_step_mode(val).is_none() {
                return Err(DomainError::BadData(
                    MEMBER_ONBOARDING_INVALID_STEP_MODE_MESSAGE.to_string(),
                ));
            }
        }
    }
    if let Some(val) = body.get("customInstructionsTitle") {
        if let Some(err) = validate_custom_instructions_title(val) {
            return Err(DomainError::BadData(err.to_string()));
        }
    }
    if let Some(val) = body.get("customInstructionsMarkdown") {
        if let Some(err) = validate_custom_instructions_markdown(val) {
            return Err(DomainError::BadData(err.to_string()));
        }
    }

    let next_open = body
        .get("openForNewMembersOnJoin")
        .and_then(Value::as_bool)
        .unwrap_or(current.open_for_new_members_on_join);
    let next_enabled_at = if next_open {
        if current.open_for_new_members_on_join {
            current
                .enabled_at
                .clone()
                .or_else(|| Some(now_iso.to_string()))
        } else {
            Some(now_iso.to_string())
        }
    } else {
        None
    };

    let next_title = match body.get("customInstructionsTitle") {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(_) => String::new(),
        None => current.custom_instructions_title.clone(),
    };
    let next_markdown = match body.get("customInstructionsMarkdown") {
        Some(Value::String(s)) => normalize_instructions_markdown(s),
        Some(_) => String::new(),
        None => current.custom_instructions_markdown.clone(),
    };
    let next_custom_mode = body
        .get("customInstructionsStepMode")
        .and_then(is_step_mode)
        .map(ToString::to_string)
        .unwrap_or_else(|| current.custom_instructions_step_mode.clone());
    if next_custom_mode != "off" && next_markdown.is_empty() {
        return Err(DomainError::BadData(
            MEMBER_ONBOARDING_INSTRUCTIONS_MISSING_MESSAGE.to_string(),
        ));
    }

    Ok(ParsedOnboardingConfig {
        open_for_new_members_on_join: next_open,
        enabled_at: next_enabled_at,
        phone_step_mode: body
            .get("phoneStepMode")
            .and_then(is_step_mode)
            .map(ToString::to_string)
            .unwrap_or_else(|| current.phone_step_mode.clone()),
        workspace_step_mode: body
            .get("workspaceStepMode")
            .and_then(is_step_mode)
            .map(ToString::to_string)
            .unwrap_or_else(|| current.workspace_step_mode.clone()),
        test_page_step_mode: body
            .get("testPageStepMode")
            .and_then(is_step_mode)
            .map(ToString::to_string)
            .unwrap_or_else(|| current.test_page_step_mode.clone()),
        custom_instructions_step_mode: next_custom_mode,
        custom_instructions_title: next_title,
        custom_instructions_markdown: next_markdown,
    })
}

pub(super) async fn read_member_onboarding_user_state_iso(
    state: &CoreDomainState,
    project_id: &str,
    user_id: &str,
) -> Result<(Option<String>, Option<String>), DomainError> {
    if let Some(pool) = state.store.pg_pool() {
        let (Ok(pid), Ok(uid)) = (Uuid::parse_str(project_id), Uuid::parse_str(user_id)) else {
            return Ok((None, None));
        };
        let raw: Option<Option<Value>> = sqlx::query_scalar(
            r#"SELECT "memberOnboardingState" FROM "ProjectUserPreference"
               WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .bind(uid)
        .fetch_optional(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
        let obj = raw.flatten();
        let read_iso = |key: &str| -> Option<String> {
            obj.as_ref()
                .and_then(|v| v.get(key))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        };
        return Ok((read_iso("completedAt"), read_iso("deferredAt")));
    }

    let progress = state
        .store
        .get_member_onboarding(project_id, user_id)
        .await?;
    let iso = progress
        .updated_at_ms
        .and_then(|ms| Utc.timestamp_millis_opt(ms).single())
        .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true));
    let completed_at = if progress.completed {
        iso.clone()
    } else {
        None
    };
    let deferred_at = if progress.deferred { iso } else { None };
    Ok((completed_at, deferred_at))
}

pub(super) async fn build_member_onboarding_answer(
    state: &CoreDomainState,
    props: &ou_db_pg::InteractionProps,
    project_id: &str,
    user_id: &str,
) -> Result<Value, DomainError> {
    let (raw_config, is_require_phone_for_on_call_on, created_by_user_id, member_joined_at) =
        if let Some(pool) = state.store.pg_pool() {
            let (pid, uid) = (
                Uuid::parse_str(project_id)
                    .map_err(|_| DomainError::NotFound("Project not found.".to_string()))?,
                Uuid::parse_str(user_id)
                    .map_err(|_| DomainError::BadData("Invalid user ID.".to_string()))?,
            );
            let row = sqlx::query(
                r#"SELECT "memberOnboardingConfig", "requirePhoneMethodForOnCall", "createdByUserId"
                   FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(pid)
            .fetch_optional(pool)
            .await
            .map_err(|e| DomainError::Internal(e.to_string()))?
            .ok_or_else(|| DomainError::NotFound("Project not found.".to_string()))?;
            let raw_cfg: Option<Value> = row.try_get("memberOnboardingConfig").ok().flatten();
            let req_phone = row
                .try_get::<Option<bool>, _>("requirePhoneMethodForOnCall")
                .ok()
                .flatten()
                .unwrap_or(false);
            let creator: Option<Uuid> = row.try_get("createdByUserId").ok().flatten();
            let joined: Option<DateTime<Utc>> = sqlx::query_scalar(
                r#"SELECT COALESCE("invitationAcceptedAt", "createdAt")
                   FROM "TeamMember"
                   WHERE "projectId" = $1 AND "userId" = $2
                     AND "hasAcceptedInvitation" = true AND "deletedAt" IS NULL
                   ORDER BY "createdAt" ASC LIMIT 1"#,
            )
            .bind(pid)
            .bind(uid)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
            (raw_cfg, req_phone, creator.map(|u| u.to_string()), joined)
        } else {
            let project = require_project(state, project_id).await?;
            let raw_cfg = if project.onboarding_config.is_null() {
                None
            } else {
                Some(project.onboarding_config.clone())
            };
            (raw_cfg, false, None, None)
        };

    let config = parse_member_onboarding_config(raw_config.as_ref());
    let has_explicit_phone = raw_config
        .as_ref()
        .and_then(Value::as_object)
        .and_then(|o| o.get("phoneStepMode"))
        .and_then(is_step_mode)
        .is_some();
    let effective_phone_step_mode = if !has_explicit_phone && is_require_phone_for_on_call_on {
        "required".to_string()
    } else {
        config.phone_step_mode.clone()
    };

    let (completed_at, deferred_at) =
        read_member_onboarding_user_state_iso(state, project_id, user_id).await?;

    let is_project_creator = created_by_user_id
        .as_deref()
        .is_some_and(|c| c.eq_ignore_ascii_case(user_id));
    let has_any_step = effective_phone_step_mode != "off"
        || config.workspace_step_mode != "off"
        || config.test_page_step_mode != "off"
        || (config.custom_instructions_step_mode != "off"
            && !config.custom_instructions_markdown.trim().is_empty());

    let mut should_auto_open = config.open_for_new_members_on_join
        && !is_project_creator
        && completed_at.is_none()
        && deferred_at.is_none()
        && has_any_step;
    if should_auto_open {
        if let (Some(enabled_str), Some(joined)) = (config.enabled_at.as_deref(), member_joined_at)
        {
            if let Ok(enabled_dt) = DateTime::parse_from_rfc3339(enabled_str) {
                if joined.timestamp_millis() < enabled_dt.timestamp_millis() {
                    should_auto_open = false;
                }
            }
        }
    }

    let can_edit_config = props.is_master_admin
        || holds_any_of(props, project_id, MEMBER_ONBOARDING_EDIT_PERMISSIONS);

    Ok(json!({
        "config": config.to_json(),
        "effectivePhoneStepMode": effective_phone_step_mode,
        "isRequirePhoneForOnCallOn": is_require_phone_for_on_call_on,
        "userState": {
            "completedAt": completed_at,
            "deferredAt": deferred_at,
        },
        "shouldAutoOpen": should_auto_open,
        "canEditConfig": can_edit_config,
    }))
}

pub(super) async fn get_member_onboarding(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    let uid = assert_authenticated_project_member(&props, &project_id)?;
    let answer = build_member_onboarding_answer(&state, &props, &project_id, &uid).await?;
    Ok(Json(answer))
}

pub(super) async fn update_onboarding_config(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    let uid = assert_authenticated_project_member(&props, &project_id)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        MEMBER_ONBOARDING_EDIT_PERMISSIONS,
        MEMBER_ONBOARDING_EDIT_DENIED_MESSAGE,
    )?;

    let now_iso = Utc
        .timestamp_millis_opt(state.now_ms())
        .single()
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(SecondsFormat::Millis, true);

    if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::NotFound("Project not found.".to_string()))?;
        let raw_cfg: Option<Option<Value>> = sqlx::query_scalar(
            r#"SELECT "memberOnboardingConfig" FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .fetch_optional(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
        let Some(existing_raw) = raw_cfg else {
            return Err(DomainError::NotFound("Project not found.".to_string()));
        };
        let current = parse_member_onboarding_config(existing_raw.as_ref());
        let next = apply_member_onboarding_config_update(&current, &payload, &now_iso)?;
        let next_json = next.to_json();
        sqlx::query(
            r#"UPDATE "Project"
               SET "memberOnboardingConfig" = $2, "version" = "version" + 1, "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .bind(&next_json)
        .execute(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
    } else {
        let mut project = require_project(&state, &project_id).await?;
        let current = parse_member_onboarding_config(Some(&project.onboarding_config));
        let next = apply_member_onboarding_config_update(&current, &payload, &now_iso)?;
        project.onboarding_config = next.to_json();
        state.store.upsert_project(project).await?;
    }

    let answer = build_member_onboarding_answer(&state, &props, &project_id, &uid).await?;
    Ok(Json(answer))
}

pub(super) async fn update_member_onboarding_user_timestamp(
    state: &CoreDomainState,
    project_id: &str,
    user_id: &str,
    mark_completed: bool,
) -> Result<(), DomainError> {
    let now_ms = state.now_ms();
    let now_iso = Utc
        .timestamp_millis_opt(now_ms)
        .single()
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(SecondsFormat::Millis, true);
    if let Some(pool) = state.store.pg_pool() {
        let (pid, uid) = (
            Uuid::parse_str(project_id)
                .map_err(|_| DomainError::NotFound("Project not found.".to_string()))?,
            Uuid::parse_str(user_id)
                .map_err(|_| DomainError::BadData("Invalid user ID.".to_string()))?,
        );
        let (cur_completed, cur_deferred) =
            read_member_onboarding_user_state_iso(state, project_id, user_id).await?;
        let next_json = if mark_completed {
            json!({
                "completedAt": now_iso,
                "deferredAt": cur_deferred,
            })
        } else {
            json!({
                "completedAt": cur_completed,
                "deferredAt": now_iso,
            })
        };
        sqlx::query(
            r#"INSERT INTO "ProjectUserPreference" ("projectId", "userId", "memberOnboardingState", "version")
               VALUES ($1, $2, $3, 1)
               ON CONFLICT ("projectId", "userId") DO UPDATE SET
                 "memberOnboardingState" = EXCLUDED."memberOnboardingState",
                 "updatedAt" = now(),
                 "version" = "ProjectUserPreference"."version" + 1"#,
        )
        .bind(pid)
        .bind(uid)
        .bind(next_json)
        .execute(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
    } else {
        let cur = state
            .store
            .get_member_onboarding(project_id, user_id)
            .await?;
        let next = MemberOnboardingState {
            completed: if mark_completed { true } else { cur.completed },
            deferred: if mark_completed { cur.deferred } else { true },
            updated_at_ms: Some(now_ms),
        };
        state
            .store
            .set_member_onboarding(project_id, user_id, next)
            .await?;
    }
    Ok(())
}

pub(super) async fn complete_onboarding(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    let uid = assert_authenticated_project_member(&props, &project_id)?;
    let _ = require_project(&state, &project_id).await?;
    update_member_onboarding_user_timestamp(&state, &project_id, &uid, true).await?;
    let answer = build_member_onboarding_answer(&state, &props, &project_id, &uid).await?;
    Ok(Json(answer))
}

pub(super) async fn defer_onboarding(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    let uid = assert_authenticated_project_member(&props, &project_id)?;
    let _ = require_project(&state, &project_id).await?;
    update_member_onboarding_user_timestamp(&state, &project_id, &uid, false).await?;
    let answer = build_member_onboarding_answer(&state, &props, &project_id, &uid).await?;
    Ok(Json(answer))
}
