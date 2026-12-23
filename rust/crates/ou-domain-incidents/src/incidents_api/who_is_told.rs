//! `AffectedResourceSearchAPI` and `WhoIsToldAPI` HTTP route handlers.

use super::*;

// ============================================================================
// AffectedResourceSearchAPI, WhoIsToldAPI, WhoWasToldAPI, AI Activity API
// ============================================================================

/// Default items listed per kind in `POST /affected-resources/search`
/// (`AFFECTED_RESOURCE_SEARCH_DEFAULT_LIMIT`).
pub(super) const AFFECTED_RESOURCE_SEARCH_DEFAULT_LIMIT: usize = 15;
/// Maximum items listed per kind (`AFFECTED_RESOURCE_SEARCH_MAX_LIMIT`).
pub(super) const AFFECTED_RESOURCE_SEARCH_MAX_LIMIT: usize = 50;
/// Maximum search text length (`AFFECTED_RESOURCE_SEARCH_MAX_TEXT_LENGTH`).
pub(super) const AFFECTED_RESOURCE_SEARCH_MAX_TEXT_LENGTH: usize = 200;

/// Metadata for one of the 18 `AffectedResourceKind` models (`AffectedResourceSearch.ts`).
pub(super) struct AffectedResourceKindMeta {
    /// PascalCase `AffectedResourceKind` wire name (e.g. `"Monitor"`, `"VMwareVCenter"`).
    kind: &'static str,
    /// camelCase internal store kind (e.g. `"monitor"`, `"vmwareVCenter"`).
    camel_kind: &'static str,
    /// Read permissions from canonical Schema IR.
    read: TableAccess,
}

/// All 18 `AffectedResourceKind` models in enum order (`AFFECTED_RESOURCE_KINDS`).
pub(super) const AFFECTED_RESOURCE_KINDS_META: [AffectedResourceKindMeta; 18] = [
    AffectedResourceKindMeta {
        kind: "Monitor",
        camel_kind: "monitor",
        read: TableAccess::from_ir(ir_table_permissions::MONITOR, DatabaseRequestType::Read),
    },
    AffectedResourceKindMeta {
        kind: "Host",
        camel_kind: "host",
        read: TableAccess::from_ir(ir_table_permissions::HOST, DatabaseRequestType::Read),
    },
    AffectedResourceKindMeta {
        kind: "NetworkDevice",
        camel_kind: "networkDevice",
        read: TableAccess::from_ir(
            ir_table_permissions::NETWORK_DEVICE,
            DatabaseRequestType::Read,
        ),
    },
    AffectedResourceKindMeta {
        kind: "KubernetesCluster",
        camel_kind: "kubernetesCluster",
        read: TableAccess::from_ir(
            ir_table_permissions::KUBERNETES_CLUSTER,
            DatabaseRequestType::Read,
        ),
    },
    AffectedResourceKindMeta {
        kind: "DockerHost",
        camel_kind: "dockerHost",
        read: TableAccess::from_ir(ir_table_permissions::DOCKER_HOST, DatabaseRequestType::Read),
    },
    AffectedResourceKindMeta {
        kind: "PodmanHost",
        camel_kind: "podmanHost",
        read: TableAccess::from_ir(ir_table_permissions::PODMAN_HOST, DatabaseRequestType::Read),
    },
    AffectedResourceKindMeta {
        kind: "ProxmoxCluster",
        camel_kind: "proxmoxCluster",
        read: TableAccess::from_ir(
            ir_table_permissions::PROXMOX_CLUSTER,
            DatabaseRequestType::Read,
        ),
    },
    AffectedResourceKindMeta {
        kind: "OpenStackCloud",
        camel_kind: "openStackCloud",
        read: TableAccess::from_ir(
            ir_table_permissions::OPEN_STACK_CLOUD,
            DatabaseRequestType::Read,
        ),
    },
    AffectedResourceKindMeta {
        kind: "VMwareVCenter",
        camel_kind: "vmwareVCenter",
        read: TableAccess::from_ir(
            ir_table_permissions::V_MWARE_V_CENTER,
            DatabaseRequestType::Read,
        ),
    },
    AffectedResourceKindMeta {
        kind: "XcpNgPool",
        camel_kind: "xcpNgPool",
        read: TableAccess::from_ir(ir_table_permissions::XCP_NG_POOL, DatabaseRequestType::Read),
    },
    AffectedResourceKindMeta {
        kind: "CephCluster",
        camel_kind: "cephCluster",
        read: TableAccess::from_ir(
            ir_table_permissions::CEPH_CLUSTER,
            DatabaseRequestType::Read,
        ),
    },
    AffectedResourceKindMeta {
        kind: "StorageArray",
        camel_kind: "storageArray",
        read: TableAccess::from_ir(
            ir_table_permissions::STORAGE_ARRAY,
            DatabaseRequestType::Read,
        ),
    },
    AffectedResourceKindMeta {
        kind: "DockerSwarmCluster",
        camel_kind: "dockerSwarmCluster",
        read: TableAccess::from_ir(
            ir_table_permissions::DOCKER_SWARM_CLUSTER,
            DatabaseRequestType::Read,
        ),
    },
    AffectedResourceKindMeta {
        kind: "IoTFleet",
        camel_kind: "iotFleet",
        read: TableAccess::from_ir(ir_table_permissions::IO_T_FLEET, DatabaseRequestType::Read),
    },
    AffectedResourceKindMeta {
        kind: "DatabaseServer",
        camel_kind: "databaseServer",
        read: TableAccess::from_ir(
            ir_table_permissions::DATABASE_SERVER,
            DatabaseRequestType::Read,
        ),
    },
    AffectedResourceKindMeta {
        kind: "CloudResource",
        camel_kind: "cloudResource",
        read: TableAccess::from_ir(
            ir_table_permissions::CLOUD_RESOURCE,
            DatabaseRequestType::Read,
        ),
    },
    AffectedResourceKindMeta {
        kind: "NetworkSite",
        camel_kind: "networkSite",
        read: TableAccess::from_ir(
            ir_table_permissions::NETWORK_SITE,
            DatabaseRequestType::Read,
        ),
    },
    AffectedResourceKindMeta {
        kind: "Service",
        camel_kind: "service",
        read: TableAccess::from_ir(ir_table_permissions::SERVICE, DatabaseRequestType::Read),
    },
];

pub(super) fn find_affected_resource_kind_meta(
    raw: &str,
) -> Option<&'static AffectedResourceKindMeta> {
    AFFECTED_RESOURCE_KINDS_META.iter().find(|m| m.kind == raw)
}

pub(super) fn valid_affected_resource_kinds_list() -> String {
    AFFECTED_RESOURCE_KINDS_META
        .iter()
        .map(|m| m.kind)
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) fn parse_affected_resource_kinds(
    value: Option<&Value>,
    field_name: &str,
) -> Result<Vec<&'static AffectedResourceKindMeta>, DomainError> {
    let Some(val) = value else {
        return Ok(Vec::new());
    };
    if val.is_null() {
        return Ok(Vec::new());
    }
    let Some(arr) = val.as_array() else {
        return Err(DomainError::BadData(format!(
            "{field_name} must be a list of resource kinds."
        )));
    };
    let mut out: Vec<&'static AffectedResourceKindMeta> = Vec::new();
    let mut seen: HashSet<&'static str> = HashSet::new();
    for item in arr {
        let Some(name) = item.as_str() else {
            let preview: String = item.to_string().chars().take(60).collect();
            return Err(DomainError::BadData(format!(
                "{field_name} lists {preview}, which is not a kind of resource. Use one of: {}.",
                valid_affected_resource_kinds_list()
            )));
        };
        let Some(meta) = find_affected_resource_kind_meta(name) else {
            let preview: String = serde_json::to_string(name)
                .unwrap_or_else(|_| "\"\"".to_string())
                .chars()
                .take(60)
                .collect();
            return Err(DomainError::BadData(format!(
                "{field_name} lists {preview}, which is not a kind of resource. Use one of: {}.",
                valid_affected_resource_kinds_list()
            )));
        };
        if seen.insert(meta.kind) {
            out.push(meta);
        }
    }
    Ok(out)
}

/// Evaluates per-record label & owned-scope read access for one affected resource
/// (`AffectedResourceSearch` reads each kind with the caller's own props).
pub(super) fn may_reach_affected_resource(
    meta: &AffectedResourceKindMeta,
    props: &InteractionProps,
    project_id: &str,
    caller_team_ids: &[String],
    entry: &AffectedResourceEntry,
) -> bool {
    if props.is_root || props.is_master_admin {
        return true;
    }
    let held = RbacEngine::held_permissions_for(props, Some(project_id));
    let names = meta.read.names();
    let wildcard = meta.read.model.wildcard(DatabaseRequestType::Read);
    let carries_any = |target: &[String]| {
        target.iter().any(|l| {
            entry
                .label_ids
                .iter()
                .any(|own| own.trim().eq_ignore_ascii_case(l.trim()))
        })
    };
    // Any labelled block matching a label on this resource hides it.
    let mut blocking = names.clone();
    if let Some(wc) = wildcard {
        let wc_granting = held.allowed.contains(wc) && !held.blocked.contains(wc);
        let own_project_wide = names.iter().any(|n| held.allowed_project_wide.contains(*n));
        if wc_granting && !own_project_wide {
            blocking.push(wc);
        }
    }
    if meta.read.model.has_labels
        && held.rows.iter().any(|row| {
            row.is_block_row()
                && blocking.contains(&row.permission.as_str())
                && carries_any(&row.label_ids)
        })
    {
        return false;
    }

    let grants = held.matching_allow_rows(&names, wildcard);
    if grants.iter().any(|r| r.is_project_wide()) {
        return true;
    }
    // Global permission (unless SSO sign-in is awaited for this tenant).
    let sso_awaited = props
        .user_tenant_access_permission
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(project_id))
        .is_some_and(|(_, p)| p.is_sso_sign_in_awaited);
    if !sso_awaited {
        if let Some(ref g) = props.user_global_access_permission {
            if g.global_permissions
                .iter()
                .any(|p| names.contains(&p.as_str()) || wildcard == Some(p.as_str()))
            {
                return true;
            }
        }
    }
    if meta.read.model.has_labels
        && grants
            .iter()
            .filter(|r| r.is_limited_to_labels())
            .any(|r| carries_any(&r.label_ids))
    {
        return true;
    }
    if grants.iter().any(|r| r.is_owned_scoped()) {
        let user_owns = props.user_id.as_deref().is_some_and(|uid| {
            entry
                .owner_user_ids
                .iter()
                .any(|o| o.eq_ignore_ascii_case(uid))
        });
        let team_owns = caller_team_ids.iter().any(|tid| {
            entry
                .owner_team_ids
                .iter()
                .any(|o| o.eq_ignore_ascii_case(tid))
        });
        if user_owns || team_owns {
            return true;
        }
    }
    false
}

pub(super) fn affected_resource_match_rank(
    entry: &AffectedResourceEntry,
    search_lower: &str,
) -> Option<u8> {
    if search_lower.is_empty() {
        return Some(0);
    }
    let name_lower = entry.name.to_lowercase();
    if name_lower == search_lower {
        return Some(0);
    }
    if name_lower.starts_with(search_lower) {
        return Some(1);
    }
    if name_lower.contains(search_lower) {
        return Some(2);
    }
    let extra_matches = entry
        .detail
        .as_deref()
        .is_some_and(|d| d.to_lowercase().contains(search_lower))
        || entry
            .subtitle
            .as_deref()
            .is_some_and(|s| s.to_lowercase().contains(search_lower))
        || entry
            .search_text
            .as_deref()
            .is_some_and(|t| t.to_lowercase().contains(search_lower));
    extra_matches.then_some(3)
}

/// `POST /affected-resources/search` (`AffectedResourceSearchAPI`, #14084).
///
/// Accepts `AffectedResourceSearchRequest` (`search`, required PascalCase `kinds` across all 18
/// `AffectedResourceKind` tables, optional `countKinds`, optional `limitPerKind` defaulting to 15),
/// enforces per-table read permissions and label/owned scope, matches name/description/detail,
/// and returns `AffectedResourceSearchResult` (`{ kinds, counts, unreadableKinds }`).
pub(super) async fn search_affected_resources(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    let raw_body = body.map(|Json(v)| v);
    let body_map = match raw_body {
        Some(Value::Object(map)) => map,
        _ => {
            return Err(DomainError::BadData(
                "The search must be a JSON object with search and kinds.".to_string(),
            ));
        }
    };
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        Some(body_map.clone()),
    )
    .await?;
    let project_id = assert_authenticated_project_principal(&props)?;

    let search = match body_map.get("search") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            let capped: String = trimmed
                .chars()
                .take(AFFECTED_RESOURCE_SEARCH_MAX_TEXT_LENGTH)
                .collect();
            capped.trim().to_string()
        }
        Some(_) => {
            return Err(DomainError::BadData("search must be text.".to_string()));
        }
    };
    let search_lower = search.to_lowercase();

    let requested_kinds = parse_affected_resource_kinds(body_map.get("kinds"), "kinds")?;
    if requested_kinds.is_empty() {
        return Err(DomainError::BadData(
            "kinds must name at least one kind of resource to search.".to_string(),
        ));
    }
    let listed_set: HashSet<&'static str> = requested_kinds.iter().map(|m| m.kind).collect();
    let count_kinds: Vec<&'static AffectedResourceKindMeta> =
        parse_affected_resource_kinds(body_map.get("countKinds"), "countKinds")?
            .into_iter()
            .filter(|m| !listed_set.contains(m.kind))
            .collect();

    let limit_per_kind = match body_map.get("limitPerKind") {
        None | Some(Value::Null) => AFFECTED_RESOURCE_SEARCH_DEFAULT_LIMIT,
        Some(Value::Number(n)) => {
            let Some(f) = n.as_f64().filter(|v| v.is_finite()) else {
                return Err(DomainError::BadData(
                    "limitPerKind must be a number.".to_string(),
                ));
            };
            (f.floor() as i64).clamp(1, AFFECTED_RESOURCE_SEARCH_MAX_LIMIT as i64) as usize
        }
        Some(Value::String(s)) => {
            let parsed = s
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
                .ok_or_else(|| {
                    DomainError::BadData("limitPerKind must be a number.".to_string())
                })?;
            (parsed.floor() as i64).clamp(1, AFFECTED_RESOURCE_SEARCH_MAX_LIMIT as i64) as usize
        }
        Some(_) => {
            return Err(DomainError::BadData(
                "limitPerKind must be a number.".to_string(),
            ));
        }
    };

    let all = state
        .incidents_store
        .list_affected_resources(&project_id)
        .await?;
    let teams = caller_teams(&state, &props, &project_id).await;

    let mut kinds_out = Vec::new();
    let mut counts_out = Vec::new();
    let mut unreadable_kinds: Vec<&'static str> = Vec::new();

    for meta in requested_kinds {
        if !meta.read.is_held(&props, &project_id) {
            unreadable_kinds.push(meta.kind);
            continue;
        }
        let mut matched: Vec<(u8, &AffectedResourceEntry)> = all
            .iter()
            .filter(|r| {
                (r.kind.eq_ignore_ascii_case(meta.kind)
                    || r.kind.eq_ignore_ascii_case(meta.camel_kind))
                    && may_reach_affected_resource(meta, &props, &project_id, &teams, r)
            })
            .filter_map(|r| affected_resource_match_rank(r, &search_lower).map(|rank| (rank, r)))
            .collect();
        matched.sort_by(|(ra, a), (rb, b)| {
            ra.cmp(rb)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.id.cmp(&b.id))
        });
        let total = matched.len();
        let matches: Vec<Value> = matched
            .into_iter()
            .take(limit_per_kind)
            .map(|(_, r)| {
                let mut obj = Map::new();
                obj.insert("_id".to_string(), json!(r.id));
                obj.insert("name".to_string(), json!(r.name));
                let detail = r
                    .detail
                    .as_deref()
                    .map(str::trim)
                    .filter(|d| !d.is_empty())
                    .or_else(|| {
                        (meta.kind == "NetworkDevice")
                            .then(|| {
                                r.subtitle
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                            })
                            .flatten()
                    });
                if let Some(detail) = detail {
                    obj.insert("detail".to_string(), json!(detail));
                }
                Value::Object(obj)
            })
            .collect();
        kinds_out.push(json!({
            "kind": meta.kind,
            "count": total,
            "matches": matches,
        }));
    }

    for meta in count_kinds {
        if !meta.read.is_held(&props, &project_id) {
            unreadable_kinds.push(meta.kind);
            continue;
        }
        let total = all
            .iter()
            .filter(|r| {
                (r.kind.eq_ignore_ascii_case(meta.kind)
                    || r.kind.eq_ignore_ascii_case(meta.camel_kind))
                    && may_reach_affected_resource(meta, &props, &project_id, &teams, r)
                    && affected_resource_match_rank(r, &search_lower).is_some()
            })
            .count();
        counts_out.push(json!({
            "kind": meta.kind,
            "count": total,
        }));
    }

    Ok(json_no_cache(&json!({
        "kinds": kinds_out,
        "counts": counts_out,
        "unreadableKinds": unreadable_kinds,
    })))
}

pub(super) const WHO_IS_TOLD_POLICY_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::ON_CALL_DUTY_POLICY,
    DatabaseRequestType::Read,
);

/// Accumulator passed while evaluating each policy referenced in `WhoIsTold`.
struct WhoIsToldPolicyAccumulator {
    breaks: Vec<Value>,
    compat_policies: Vec<Value>,
    seen_compat_policies: HashSet<String>,
    visible_policy_names: Vec<String>,
    seen_policy_names: HashSet<String>,
    has_hidden_policy: bool,
    reachable_user_ids: HashSet<String>,
}

struct WhoIsToldPolicyContext<'a> {
    project_id: &'a str,
    overrides: &'a [UserOverrideRecord],
    empty_passed: &'a HashSet<String>,
    settings: &'a crate::state::ProjectReadinessSettings,
    now: DateTime<Utc>,
}

/// Evaluates one policy's escalation levels and per-person reachability for `WhoIsTold`.
async fn evaluate_who_is_told_policy(
    state: &IncidentsDomainState,
    ctx: &WhoIsToldPolicyContext<'_>,
    pol: &OnCallPolicyRecord,
    is_hidden: bool,
    acc: &mut WhoIsToldPolicyAccumulator,
) -> Result<Value, DomainError> {
    let WhoIsToldPolicyContext {
        project_id,
        overrides,
        empty_passed,
        settings,
        now,
    } = *ctx;
    let key = pol.id.to_lowercase();
    let rules = state.oncall_store.list_escalation_rules(&pol.id).await?;
    if is_hidden {
        acc.has_hidden_policy = true;
        return Ok(json!({
            "id": pol.id,
            "name": "",
            "isHidden": true,
            "isNamedByCriteria": true,
            "ruleIds": [],
            "pagesAtOnce": true,
            "levelCount": rules.len(),
            "people": [],
            "notPaged": [],
        }));
    }
    if acc.seen_compat_policies.insert(key) {
        acc.compat_policies.push(json!({
            "policyId": pol.id,
            "policyName": pol.name,
            "levelCount": rules.len(),
        }));
    }
    if acc.seen_policy_names.insert(pol.name.clone()) {
        acc.visible_policy_names.push(pol.name.clone());
    }

    let mut people_json: Vec<Value> = Vec::new();
    let mut not_paged: Vec<String> = Vec::new();
    let mut not_paged_codes: Vec<Value> = Vec::new();
    let mut later_levels: Vec<Value> = Vec::new();

    if rules.is_empty() {
        let msg = "This policy has no escalation levels.".to_string();
        not_paged.push(msg.clone());
        not_paged_codes.push(json!({
            "code": "PolicyHasNoLevels",
            "message": msg,
        }));
        acc.breaks.push(json!({
            "kind": "PolicyHasNoLevels",
            "fix": "OnCallPolicy",
            "policyId": pol.id,
            "policyName": pol.name,
        }));
    } else {
        for (idx, rule) in rules.iter().enumerate() {
            let (targets, _) = state
                .escalation_engine
                .resolve_rule_targets(pol, rule, overrides, empty_passed, now)
                .await?;
            let mut level_people: Vec<Value> = Vec::new();
            let mut level_not_paged: Vec<String> = Vec::new();
            let mut level_not_paged_codes: Vec<Value> = Vec::new();

            if targets.is_empty() {
                let msg = format!(
                    "Level {} reaches nobody who is on call right now.",
                    rule.order
                );
                level_not_paged.push(msg.clone());
                level_not_paged_codes.push(json!({
                    "code": "LevelNamesNobody",
                    "levelOrder": rule.order,
                    "message": msg,
                }));
                if idx == 0 {
                    acc.breaks.push(json!({
                        "kind": "PolicyReachesNobody",
                        "fix": "OnCallPolicy",
                        "policyId": pol.id,
                        "policyName": pol.name,
                    }));
                } else {
                    acc.breaks.push(json!({
                        "kind": "PolicyLaterLevelReachesNobody",
                        "fix": "OnCallPolicy",
                        "policyId": pol.id,
                        "policyName": pol.name,
                        "levelOrder": rule.order,
                    }));
                }
            } else {
                let profiles = state
                    .oncall_store
                    .resolve_user_profiles(project_id, &targets)
                    .await
                    .unwrap_or_default();
                for uid in &targets {
                    let readiness = state
                        .oncall_store
                        .get_user_readiness(project_id, uid)
                        .await?;
                    let name = readiness
                        .as_ref()
                        .map(|r| r.user_name.trim())
                        .filter(|n| !n.is_empty())
                        .map(str::to_string)
                        .or_else(|| {
                            profiles
                                .get(&uid.to_lowercase())
                                .and_then(|p| p.name.clone().or_else(|| p.email.clone()))
                        })
                        .unwrap_or_else(|| uid.clone());
                    let is_opted_out = readiness.as_ref().is_some_and(|r| {
                        !r.coverage.is_empty() && r.coverage.iter().all(|c| c.is_opt_out)
                    });
                    let has_rule = readiness
                        .as_ref()
                        .is_some_and(|r| r.coverage.iter().any(|c| c.has_rule));
                    let channels: Vec<String> = readiness
                        .as_ref()
                        .map(|r| {
                            r.methods
                                .iter()
                                .filter(|m| {
                                    (m.is_verified || m.is_usable_unverified) && !m.is_undelivered
                                })
                                .map(|m| m.method_type.clone())
                                .collect()
                        })
                        .unwrap_or_default();
                    let is_fallback = !has_rule && settings.is_fallback_enabled;
                    let (is_reachable, problem) = if is_opted_out {
                        (false, Some("OptedOut"))
                    } else if !has_rule && !settings.is_fallback_enabled {
                        (false, Some("NoRuleNoFallback"))
                    } else if readiness.is_some() && channels.is_empty() {
                        (false, Some("NoVerifiedMethod"))
                    } else {
                        (true, None)
                    };
                    if is_reachable {
                        acc.reachable_user_ids.insert(uid.to_lowercase());
                    } else if let Some(prob) = problem {
                        acc.breaks.push(json!({
                            "kind": "PersonUnreachable",
                            "fix": "UserOnCallRules",
                            "policyId": pol.id,
                            "policyName": pol.name,
                            "userId": uid,
                            "userName": name,
                            "problem": prob,
                        }));
                    }
                    let mut person_obj = Map::new();
                    person_obj.insert("userId".to_string(), json!(uid));
                    person_obj.insert("name".to_string(), json!(name));
                    person_obj.insert("channels".to_string(), json!(channels));
                    person_obj.insert("isFallback".to_string(), json!(is_fallback));
                    person_obj.insert("isReachable".to_string(), json!(is_reachable));
                    if let Some(prob) = problem {
                        person_obj.insert("problem".to_string(), json!(prob));
                    }
                    level_people.push(Value::Object(person_obj));
                }
            }

            if idx == 0 {
                people_json = level_people;
                not_paged = level_not_paged;
                not_paged_codes = level_not_paged_codes;
            } else {
                later_levels.push(json!({
                    "order": rule.order,
                    "escalateAfterInMinutes": rule.escalate_after_in_minutes,
                    "people": level_people,
                    "notPaged": level_not_paged,
                    "notPagedCodes": level_not_paged_codes,
                }));
            }
        }
    }

    let repeat_broken = pol.repeat_policy_if_no_one_acknowledges
        && pol.repeat_policy_if_no_one_acknowledges_no_of_times == 0;
    if repeat_broken {
        acc.breaks.push(json!({
            "kind": "PolicyBrokenRepeatLoop",
            "fix": "OnCallPolicy",
            "policyId": pol.id,
            "policyName": pol.name,
        }));
    }

    Ok(json!({
        "id": pol.id,
        "name": pol.name,
        "isHidden": false,
        "isNamedByCriteria": true,
        "ruleIds": [],
        "pagesAtOnce": true,
        "levelCount": rules.len(),
        "people": people_json,
        "notPaged": not_paged,
        "notPagedCodes": not_paged_codes,
        "laterLevels": later_levels,
        "repeatPolicy": {
            "isEnabled": pol.repeat_policy_if_no_one_acknowledges,
            "repeatTimes": pol.repeat_policy_if_no_one_acknowledges_no_of_times,
            "isBroken": repeat_broken,
        },
    }))
}

/// Builds Dashboard's full `WhoIsToldResult` JSON (`packages/Common/Types/Monitor/WhoIsTold.ts`
/// + `WhoIsToldApi.ts:isWhoIsToldResult`) for a saved or draft monitor (`#14416` Row 6).
pub(super) async fn build_full_who_is_told_json(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    monitor: &MonitorSummary,
    is_draft: bool,
    refreshed: bool,
    extra_fields: Option<(&str, &str)>,
) -> Result<(Value, Vec<Value>, Vec<String>, bool, usize), DomainError> {
    if let Some(pool) = state.incidents_store.pg_pool() {
        let summary = who_is_told_pg::resolve_monitor_who_is_told_pg(
            pool,
            state,
            props,
            who_is_told_pg::WhoIsToldMonitorRequest {
                project_id,
                monitor,
                is_draft,
                refreshed,
                extra_fields,
            },
        )
        .await?;
        return Ok((
            summary.payload,
            summary.breaks,
            summary.visible_policy_names,
            summary.has_hidden_policy,
            summary.reachable_people_count,
        ));
    }
    let now = state.clock.now();
    let policies_list = state.oncall_store.list_policies(project_id).await?;
    let policies_by_id: HashMap<String, OnCallPolicyRecord> = policies_list
        .iter()
        .map(|p| (p.id.to_lowercase(), p.clone()))
        .collect();
    let policy_names: HashMap<String, String> = policies_list
        .iter()
        .map(|p| (p.id.to_lowercase(), p.name.clone()))
        .collect();
    let can_read_policies = WHO_IS_TOLD_POLICY_READ.is_held(props, project_id);

    let (incident_sevs, alert_sevs) = state
        .incidents_store
        .list_project_severities(project_id)
        .await?;
    let default_incident_sev_id = incident_sevs.first().map(|(id, _)| id.as_str());
    let default_alert_sev_id = alert_sevs.first().map(|(id, _)| id.as_str());
    let incident_sev_names: HashMap<String, String> = incident_sevs
        .iter()
        .map(|(id, name)| (id.to_lowercase(), name.clone()))
        .collect();
    let alert_sev_names: HashMap<String, String> = alert_sevs
        .iter()
        .map(|(id, name)| (id.to_lowercase(), name.clone()))
        .collect();

    let incident_rules = state
        .oncall_store
        .list_on_call_rules(project_id, OnCallRuleKind::Incident)
        .await?;
    let alert_rules = state
        .oncall_store
        .list_on_call_rules(project_id, OnCallRuleKind::Alert)
        .await?;
    let overrides: Vec<UserOverrideRecord> = state
        .oncall_store
        .list_overrides(project_id)
        .await?
        .into_iter()
        .map(|o| o.record)
        .collect();
    let settings = state
        .oncall_store
        .get_project_readiness_settings(project_id)
        .await?;

    let ctx = MonitorWhoIsToldContext {
        policy_names: &policy_names,
        can_read_policies,
        incident_severity_names: &incident_sev_names,
        default_incident_severity_id: default_incident_sev_id,
        alert_severity_names: &alert_sev_names,
        default_alert_severity_id: default_alert_sev_id,
        incident_on_call_rules: &incident_rules,
        alert_on_call_rules: &alert_rules,
    };
    let parsed: WhoIsToldResult = build_who_is_told_from_monitor(monitor, &ctx);
    let empty_passed: HashSet<String> = HashSet::new();

    let mut criteria_json: Vec<Value> = Vec::with_capacity(parsed.criteria.len());
    let mut acc = WhoIsToldPolicyAccumulator {
        breaks: Vec::new(),
        compat_policies: Vec::new(),
        seen_compat_policies: HashSet::new(),
        visible_policy_names: Vec::new(),
        seen_policy_names: HashSet::new(),
        has_hidden_policy: false,
        reachable_user_ids: HashSet::new(),
    };

    if parsed.criteria.is_empty() {
        acc.breaks.push(json!({
            "kind": "NothingHappens",
            "fix": "MonitorCriteria",
        }));
    }

    for crit in &parsed.criteria {
        let mut events_json: Vec<Value> = Vec::with_capacity(crit.events.len());
        for ev in &crit.events {
            let mut ev_policies_json: Vec<Value> = Vec::with_capacity(ev.policies.len());
            if ev.policies.is_empty() {
                acc.breaks.push(json!({
                    "kind": "NobodyPaged",
                    "fix": "MonitorCriteria",
                    "criteriaName": crit.name,
                }));
            }
            for pol_ref in &ev.policies {
                let key = pol_ref.id.to_lowercase();
                let Some(pol) = policies_by_id.get(&key) else {
                    // Cross-project or nonexistent policy reference is never leaked.
                    continue;
                };
                let evaluated = evaluate_who_is_told_policy(
                    state,
                    &WhoIsToldPolicyContext {
                        project_id,
                        overrides: &overrides,
                        empty_passed: &empty_passed,
                        settings: &settings,
                        now,
                    },
                    pol,
                    pol_ref.is_hidden,
                    &mut acc,
                )
                .await?;
                ev_policies_json.push(evaluated);
            }

            let status_pages: Vec<Value> =
                if ev.kind == crate::fire_drill::FireDrillRecordKind::Incident {
                    monitor
                        .status_page_ids
                        .iter()
                        .map(|sp_id| json!({ "id": sp_id, "name": "" }))
                        .collect()
                } else {
                    Vec::new()
                };

            let mut ev_obj = Map::new();
            ev_obj.insert("kind".to_string(), json!(ev.kind.as_str()));
            if let Some(ref eid) = ev.id {
                ev_obj.insert("id".to_string(), json!(eid));
            }
            if let Some(ref sid) = ev.severity_id {
                ev_obj.insert("severityId".to_string(), json!(sid));
            }
            ev_obj.insert("title".to_string(), json!(ev.title));
            ev_obj.insert("severityName".to_string(), json!(ev.severity_name));
            ev_obj.insert(
                "owners".to_string(),
                json!({
                    "source": "ProjectOwners",
                    "userNames": [],
                    "teamNames": [],
                }),
            );
            ev_obj.insert("ownerRules".to_string(), json!([]));
            ev_obj.insert("rules".to_string(), json!([]));
            ev_obj.insert("policies".to_string(), Value::Array(ev_policies_json));
            ev_obj.insert("statusPages".to_string(), Value::Array(status_pages));
            if let Some(hidden) = ev.is_hidden {
                ev_obj.insert("isHidden".to_string(), json!(hidden));
            }
            events_json.push(Value::Object(ev_obj));
        }

        criteria_json.push(json!({
            "id": crit.id,
            "name": crit.name,
            "events": events_json,
        }));
    }

    let mut payload = Map::new();
    payload.insert("monitorId".to_string(), json!(parsed.monitor_id));
    payload.insert("monitorName".to_string(), json!(parsed.monitor_name));
    payload.insert("checkedAt".to_string(), json!(now.to_rfc3339()));
    payload.insert("criteria".to_string(), Value::Array(criteria_json));
    payload.insert(
        "channels".to_string(),
        json!({
            "isBillingEnabled": false,
            "isSmsOn": true,
            "isCallOn": true,
            "isWhatsAppOn": true,
            "isTelegramOn": true,
            "hasOwnTwilioForSms": false,
            "hasOwnTwilioForCalls": false,
            "serverCanSendEmail": null,
            "serverCanSendSms": null,
            "serverCanCall": null,
        }),
    );
    payload.insert("breaks".to_string(), Value::Array(acc.breaks.clone()));
    payload.insert("workflows".to_string(), json!([]));
    payload.insert("dependencies".to_string(), json!([]));
    payload.insert("maintenanceWindows".to_string(), json!([]));
    // Compat fields alongside the full WhoIsToldResult contract.
    payload.insert("refreshed".to_string(), json!(refreshed));
    payload.insert("policies".to_string(), Value::Array(acc.compat_policies));
    payload.insert("statusPageIds".to_string(), json!(monitor.status_page_ids));
    if let Some((monitor_type, name)) = extra_fields {
        payload.insert("monitorType".to_string(), json!(monitor_type));
        payload.insert("name".to_string(), json!(name));
    }

    Ok((
        Value::Object(payload),
        acc.breaks,
        acc.visible_policy_names,
        acc.has_hidden_policy,
        acc.reachable_user_ids.len(),
    ))
}

pub(super) async fn who_is_told_draft(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    let body_map = parse_body_obj(body);
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        Some(body_map.clone()),
    )
    .await?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;

    // `readDraftFromBody`: a type that is one of `MonitorType`'s, and the saved monitor's ID
    // when the draft edits one.
    let monitor_type = body_map
        .get("monitorType")
        .and_then(Value::as_str)
        .filter(|s| MONITOR_TYPES.contains(s))
        .ok_or_else(|| {
            DomainError::BadData("Send the monitor's type as monitorType.".to_string())
        })?;
    let saved_monitor_id = match body_map.get("monitorId") {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) if id.is_empty() => None,
        Some(Value::String(id)) if is_uuid_text(id) => Some(id.to_lowercase()),
        Some(_) => {
            return Err(DomainError::BadData(
                "Send monitorId as the monitor's ID, or leave it out for a monitor not saved yet."
                    .to_string(),
            ));
        }
    };

    let steps = body_map
        .get("monitorSteps")
        .filter(|v| v.is_object())
        .ok_or_else(|| {
            DomainError::BadData("Send the monitor's steps as monitorSteps.".to_string())
        })?;

    // Optional legacy `onCallPolicyIds` array alongside real Dashboard `monitorStepsInstanceArray`.
    let fallback_policy_ids =
        parse_uuid_list(steps.get("onCallPolicyIds"), "onCallPolicyIds", 100)?;

    // `WhoIsToldService.getDraftMonitor`: a saved monitor is read with the caller's props;
    // seeing who a new one tells takes what creating it takes (`checkCallerMayCreate`).
    let existing_monitor = if let Some(ref monitor_id) = saved_monitor_id {
        MONITOR_READ.assert_held(&props, &project_id, "read")?;
        assert_record_readable_via_pg(&state, &props, &project_id, "Monitor", monitor_id, || {
            DomainError::BadData("Monitor not found.".to_string())
        })
        .await?;
        Some(
            state
                .incidents_store
                .get_monitor(monitor_id)
                .await?
                .filter(|m| m.project_id.eq_ignore_ascii_case(&project_id))
                .ok_or_else(|| DomainError::BadData("Monitor not found.".to_string()))?,
        )
    } else {
        assert_credential_can_write(&props)?;
        MONITOR_CREATE.assert_held(&props, &project_id, "create")?;
        None
    };

    let draft_name = body_map
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let draft_monitor = MonitorSummary {
        id: saved_monitor_id
            .clone()
            .unwrap_or_else(|| Uuid::new_v4().to_string()),
        project_id: project_id.clone(),
        name: draft_name.clone(),
        monitor_type: monitor_type.to_string(),
        status_page_ids: existing_monitor
            .as_ref()
            .map(|m| m.status_page_ids.clone())
            .unwrap_or_default(),
        monitor_group_ids: existing_monitor
            .as_ref()
            .map(|m| m.monitor_group_ids.clone())
            .unwrap_or_default(),
        on_call_policy_ids: fallback_policy_ids,
        monitor_steps: Some(steps.clone()),
        default_severity_id: existing_monitor
            .as_ref()
            .and_then(|m| m.default_severity_id.clone()),
    };

    let (result, _, _, _, _) = build_full_who_is_told_json(
        &state,
        &props,
        &project_id,
        &draft_monitor,
        true,
        false,
        Some((monitor_type, &draft_name)),
    )
    .await?;

    Ok(json_no_cache(&result))
}

pub(super) async fn who_is_told_monitor(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(monitor_id_raw): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        query.clone(),
        None,
    )
    .await?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;
    let monitor_id = parse_uuid(&monitor_id_raw, "Name the monitor by its ID.")?;

    // `WhoIsToldService.getForMonitor` reads the monitor with the caller's props: refused
    // without a permission to read monitors, and bad data when it is none of the project's.
    MONITOR_READ.assert_held(&props, &project_id, "read")?;
    assert_record_readable_via_pg(&state, &props, &project_id, "Monitor", &monitor_id, || {
        DomainError::BadData("Monitor not found.".to_string())
    })
    .await?;
    let monitor = state
        .incidents_store
        .get_monitor(&monitor_id)
        .await?
        .filter(|m| m.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::BadData("Monitor not found.".to_string()))?;

    let refreshed = query
        .get("refresh")
        .is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1");
    let (result, _, _, _, _) = build_full_who_is_told_json(
        &state,
        &props,
        &project_id,
        &monitor,
        false,
        refreshed,
        None,
    )
    .await?;

    Ok(json_no_cache(&result))
}

/// Who the monitor `monitor_id` tells when it goes down, as `props` may see it - the answer the
/// monitor's page is handed (`WhoIsToldService.getForMonitor`): refused without a permission
/// to read monitors, and bad data when it is none of the project's. OneUptime AI's
/// `who_is_told` reads it ([`crate::ai_tool_reads`]).
pub(crate) async fn monitor_who_is_told(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    monitor_id: &str,
) -> Result<Value, DomainError> {
    MONITOR_READ.assert_held(props, project_id, "read")?;
    assert_record_readable_via_pg(state, props, project_id, "Monitor", monitor_id, || {
        DomainError::BadData("Monitor not found.".to_string())
    })
    .await?;
    let monitor = state
        .incidents_store
        .get_monitor(monitor_id)
        .await?
        .filter(|m| m.project_id.eq_ignore_ascii_case(project_id))
        .ok_or_else(|| DomainError::BadData("Monitor not found.".to_string()))?;
    let (result, _, _, _, _) =
        build_full_who_is_told_json(state, props, project_id, &monitor, false, false, None).await?;
    Ok(result)
}

pub(super) async fn who_is_told_monitor_group(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(group_id_raw): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        query,
        None,
    )
    .await?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;
    let group_id = parse_uuid(&group_id_raw, "Name the monitor group by its ID.")?;

    // `WhoIsToldService.getForMonitorGroup` reads the group with the caller's props, and of
    // its monitors only those the caller may read (`WhoIsToldMonitorGroupResult`, `#14416`).
    MONITOR_GROUP_READ.assert_held(&props, &project_id, "read")?;
    if let Some(pool) = state.incidents_store.pg_pool() {
        let result = who_is_told_pg::resolve_monitor_group_who_is_told_pg(
            pool,
            &state,
            &props,
            &project_id,
            &group_id,
        )
        .await?;
        return Ok(json_no_cache(&result));
    }
    let all_in_group: Vec<_> = state
        .incidents_store
        .list_monitors(&project_id)
        .await?
        .into_iter()
        .filter(|m| {
            m.monitor_group_ids
                .iter()
                .any(|g| g.eq_ignore_ascii_case(&group_id))
        })
        .collect();
    let monitor_count = all_in_group.len();
    let monitors: Vec<_> = if MONITOR_READ.is_held(&props, &project_id) {
        all_in_group
    } else {
        Vec::new()
    };

    let checked_at = state.clock.now().to_rfc3339();
    let mut monitors_with_breaks_count = 0usize;
    let mut monitor_results = Vec::with_capacity(monitors.len());
    for m in monitors {
        let (_, breaks, policy_names, has_hidden_policy, reachable_people_count) =
            build_full_who_is_told_json(&state, &props, &project_id, &m, false, false, None)
                .await?;
        if !breaks.is_empty() {
            monitors_with_breaks_count = monitors_with_breaks_count.saturating_add(1);
        }
        monitor_results.push(json!({
            "monitorId": m.id,
            "monitorName": m.name,
            "breakCount": breaks.len(),
            "breaks": breaks,
            "policyNames": policy_names,
            "hasHiddenPolicy": has_hidden_policy,
            "reachablePeopleCount": reachable_people_count,
            "workspaceRuleCount": 0,
            "workflowCount": 0,
            "isSuppressedByDependency": false,
            "hasOngoingMaintenance": false,
            "onCallPolicyIds": m.on_call_policy_ids,
            "statusPageIds": m.status_page_ids,
        }));
    }

    Ok(json_no_cache(&json!({
        "monitorGroupId": group_id,
        "monitorGroupName": "",
        "checkedAt": checked_at,
        "monitorCount": monitor_count,
        "readableMonitorCount": monitor_results.len(),
        "monitorsWithBreaksCount": monitors_with_breaks_count,
        "monitors": monitor_results,
    })))
}
