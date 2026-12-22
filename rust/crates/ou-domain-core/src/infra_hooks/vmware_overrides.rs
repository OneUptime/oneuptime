//! A vCenter's, a cluster's, an ESXi host's or a VM's own health rules
//! (`VMwareHealthRuleOverride`, #11469), as Node's `VMwareHealthRuleOverrideService` keeps what
//! it is told only when it makes sense: the vCenter is one the caller may read, and the cluster,
//! host or VM is in it, found among its parts as the caller may read them; where the part sits
//! is copied from its row, never taken from the caller; one override per part; and each rule is
//! one the part's kind is judged by, at a value the rule can take
//! (`Common/Types/VMware/VMwareHealthRuleOverrides`). What an override is about is fixed once
//! made: it is changed by its rules.

use super::vmware_health::{RuleKind, VMWARE_HEALTH_MAX_EVALUATION_MINUTES, VMWARE_HEALTH_RULES};
use async_trait::async_trait;
use ou_db_pg::relation_id;
use ou_db_pg::{
    find_table, CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, OnUpdate,
    PgRow, UpdateBy,
};
use ou_model_hooks::js;
use serde_json::{json, Map, Value};

/// `VMWARE_HEALTH_RULE_OVERRIDE_SCOPE_ERROR`.
pub const SCOPE_ERROR: &str =
    "Choose what the rules apply to: a whole vCenter, a cluster, an ESXi host or a VM.";
/// `VMWARE_HEALTH_RULE_OVERRIDE_VCENTER_ERROR`.
pub const VCENTER_ERROR: &str = "That vCenter is not in this project, or you may not read it. Choose one of the project's vCenters.";
/// `VMWARE_HEALTH_RULE_OVERRIDE_PART_ERROR`.
pub const PART_ERROR: &str =
    "That part is not in the vCenter, or you may not read it. Choose one the vCenter reports.";
/// `VMWARE_HEALTH_RULE_OVERRIDE_TAKEN_ERROR`.
pub const TAKEN_ERROR: &str =
    "That already has rules of its own. Edit them instead of adding another.";
/// `VMWARE_HEALTH_RULE_OVERRIDE_RULES_SHAPE_ERROR`.
pub const RULES_SHAPE_ERROR: &str = "An override's rules are a list of rules and their values.";
/// `VMWARE_HEALTH_RULE_OVERRIDE_RULE_SCOPE_ERROR`.
pub const RULE_SCOPE_ERROR: &str = "That rule judges nothing an override of this kind covers. Set it on a vCenter, a cluster or a host that holds what it judges.";
/// `VMWARE_HEALTH_RULE_OVERRIDE_WAIT_ERROR`.
pub const WAIT_ERROR: &str = "A wait is a whole number of minutes from 0 to 30.";
/// `VMWARE_HEALTH_RULE_OVERRIDE_THRESHOLD_ERROR`.
pub const THRESHOLD_ERROR: &str =
    "A threshold is a whole number from 0 (a percent up to 100), or Off to turn its rule off.";

const HOST_RULES: &[&str] = &[
    "hostCpuWarningPercent",
    "hostMemoryWarningPercent",
    "hostEvaluationMinutes",
];
const DATASTORE_RULES: &[&str] = &[
    "datastoreWarningPercent",
    "datastoreCriticalPercent",
    "datastoreEvaluationMinutes",
];
const VM_RULES: &[&str] = &[
    "vmSwapOutCriticalKibPerSecond",
    "vmSwapInWarningKibPerSecond",
    "vmSwappedWarningMebibytes",
    "vmSwapEvaluationMinutes",
    "vmBalloonedWarningMebibytes",
    "vmCpuReadyWarningPercent",
    "vmMemoryCpuEvaluationMinutes",
];
const RESOURCE_POOL_RULES: &[&str] = &[
    "resourcePoolSwapOutWarningKibPerSecond",
    "resourcePoolEvaluationMinutes",
];

/// `VMwareHealthRuleScope`, with the kind of part an override of it names (none for a whole
/// vCenter).
const SCOPES: &[(&str, Option<&str>)] = &[
    ("VCenter", None),
    ("Cluster", Some("Cluster")),
    ("Host", Some("Host")),
    ("VirtualMachine", Some("VirtualMachine")),
];

/// `VMWARE_HEALTH_RULE_SCOPE_RULES`: the rules an override of a scope may set, in order.
fn scope_rules(scope: &str) -> Vec<&'static str> {
    let groups: &[&[&str]] = match scope {
        "VCenter" => &[HOST_RULES, DATASTORE_RULES, VM_RULES, RESOURCE_POOL_RULES],
        "Cluster" | "Host" => &[HOST_RULES, VM_RULES, RESOURCE_POOL_RULES],
        "VirtualMachine" => &[VM_RULES],
        _ => &[],
    };
    groups
        .iter()
        .flat_map(|group| group.iter().copied())
        .collect()
}

fn rule_kind(key: &str) -> Option<RuleKind> {
    VMWARE_HEALTH_RULES
        .iter()
        .find(|(rule, _)| *rule == key)
        .map(|(_, kind)| *kind)
}

/// `isVMwareHealthThreshold`: a number this rule's threshold (or wait) can be.
fn is_threshold(kind: RuleKind, value: f64) -> bool {
    if !value.is_finite() || value < 0.0 {
        return false;
    }
    match kind {
        RuleKind::Period => value <= VMWARE_HEALTH_MAX_EVALUATION_MINUTES,
        RuleKind::Percent => value <= 100.0,
        RuleKind::Amount => true,
    }
}

/// `getVMwareHealthRuleOverrideRulesRefusal`: why an override's rules cannot be kept - a rule
/// its scope does not judge, a value no rule can be - or `None`.
pub fn rules_refusal(scope: &str, rules: Option<&Value>) -> Option<String> {
    let rules = match rules {
        None | Some(Value::Null) => return None,
        Some(Value::Object(rules)) => rules,
        Some(_) => return Some(RULES_SHAPE_ERROR.to_string()),
    };
    let allowed = scope_rules(scope);
    for (key, value) in rules {
        let Some(kind) = rule_kind(key) else {
            return Some(format!("\"{key}\" is not a VMware health rule."));
        };
        if !allowed.contains(&key.as_str()) {
            return Some(RULE_SCOPE_ERROR.to_string());
        }
        if value.is_null() {
            if kind == RuleKind::Period {
                return Some(WAIT_ERROR.to_string());
            }
            continue;
        }
        let number = js::to_number(value);
        if number.fract() != 0.0 || !is_threshold(kind, number) {
            return Some(
                if kind == RuleKind::Period {
                    WAIT_ERROR
                } else {
                    THRESHOLD_ERROR
                }
                .to_string(),
            );
        }
    }
    None
}

/// `cleanVMwareHealthRuleOverrideRules`: the rules the scope judges, each at a value it can
/// take; a threshold set to nothing is off.
pub fn clean_rules(scope: &str, rules: Option<&Value>) -> Value {
    let mut clean = Map::new();
    let Some(rules) = rules.and_then(Value::as_object) else {
        return Value::Object(clean);
    };
    for key in scope_rules(scope) {
        let (Some(value), Some(kind)) = (rules.get(key), rule_kind(key)) else {
            continue;
        };
        if value.is_null() {
            if kind != RuleKind::Period {
                clean.insert(key.to_string(), Value::Null);
            }
            continue;
        }
        let number = js::to_number(value);
        if is_threshold(kind, number) {
            clean.insert(key.to_string(), js::number_value(number));
        }
    }
    Value::Object(clean)
}

fn select_of(columns: &[&str]) -> Map<String, Value> {
    columns
        .iter()
        .map(|column| ((*column).to_string(), Value::Bool(true)))
        .collect()
}

async fn find_one(
    ctx: HookContext<'_>,
    table_name: &str,
    query: Value,
    columns: &[&str],
    props: &InteractionProps,
) -> Result<Option<PgRow>, DbError> {
    let table = find_table(table_name)
        .ok_or_else(|| DbError::Database(format!("{table_name} table metadata missing.")))?;
    let found = ctx
        .service
        .find_by(
            table,
            query.as_object().cloned().unwrap_or_default(),
            Some(&select_of(columns)),
            None,
            0,
            1,
            props,
            false,
        )
        .await?;
    Ok(found.rows.into_iter().next())
}

fn text_or_null(row: &PgRow, key: &str) -> Value {
    row.get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map_or(Value::Null, |text| Value::String(text.to_string()))
}

/// The hooks of `VMwareHealthRuleOverride`.
#[derive(Debug, Default)]
pub struct VMwareHealthRuleOverrideHooks;

#[async_trait]
impl ModelHooks for VMwareHealthRuleOverrideHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let refuse = |message: &str| DbError::BadData(message.to_string());
        let Some(&(scope, kind)) = create_by
            .data
            .get("scope")
            .and_then(Value::as_str)
            .and_then(|scope| SCOPES.iter().find(|(name, _)| *name == scope))
        else {
            return Err(refuse(SCOPE_ERROR));
        };
        let project = create_by
            .data
            .get("projectId")
            .and_then(relation_id::read)
            .or_else(|| create_by.props.normalized_tenant_id());
        let keys = ["vmwareVCenterId", "vmwareVCenter"];
        let vcenter = relation_id::read_consistent(&create_by.data, &keys, "vCenter")?;
        let (Some(project), Some(vcenter)) = (project, vcenter) else {
            return Err(refuse(VCENTER_ERROR));
        };
        relation_id::stamp(&mut create_by.data, &keys, Some(&vcenter));
        // Read as the caller may read it in this project: another project's or an unreadable
        // vCenter is answered alike.
        let props = create_by.props.clone();
        let found = find_one(
            ctx,
            "VMwareVCenter",
            json!({ "_id": vcenter, "projectId": project }),
            &["_id"],
            &props,
        )
        .await?;
        if found.is_none() {
            return Err(refuse(VCENTER_ERROR));
        }
        let data = &mut create_by.data;
        match kind {
            None => {
                for column in [
                    "resourceExternalId",
                    "resourceName",
                    "datacenterName",
                    "clusterName",
                    "hostName",
                ] {
                    data.insert(column.to_string(), Value::Null);
                }
            }
            Some(kind) => {
                let external = data
                    .get("resourceExternalId")
                    .and_then(Value::as_str)
                    .map(|id| js::trim(id).to_string())
                    .unwrap_or_default();
                if external.is_empty() {
                    return Err(refuse(PART_ERROR));
                }
                let part = find_one(
                    ctx,
                    "VMwareResource",
                    json!({ "projectId": project, "vmwareVCenterId": vcenter, "kind": kind, "externalId": external }),
                    &["externalId", "name", "datacenterName", "clusterName", "hostName"],
                    &props,
                )
                .await?
                .ok_or_else(|| refuse(PART_ERROR))?;
                let name = text_or_null(&part, "name");
                let own_name = |is_kind: bool, key: &str| {
                    let own = text_or_null(&part, key);
                    if own.is_null() && is_kind {
                        name.clone()
                    } else {
                        own
                    }
                };
                // A cluster's and a host's own name is what its hosts and VMs name it by.
                let cluster = own_name(kind == "Cluster", "clusterName");
                let host = own_name(kind == "Host", "hostName");
                data.insert("resourceExternalId".to_string(), Value::String(external));
                data.insert("resourceName".to_string(), name.clone());
                data.insert(
                    "datacenterName".to_string(),
                    text_or_null(&part, "datacenterName"),
                );
                data.insert("clusterName".to_string(), cluster);
                data.insert("hostName".to_string(), host);
            }
        }
        let resource = data
            .get("resourceExternalId")
            .cloned()
            .filter(|value| value.as_str().is_some_and(|id| !id.is_empty()))
            .unwrap_or_else(|| json!({ "_type": "IsNull" }));
        let mut root = InteractionProps::root();
        root.ignore_hooks = true;
        let taken = find_one(
            ctx,
            "VMwareHealthRuleOverride",
            json!({ "projectId": project, "vmwareVCenterId": vcenter, "scope": scope, "resourceExternalId": resource }),
            &["_id"],
            &root,
        )
        .await?;
        if taken.is_some() {
            return Err(refuse(TAKEN_ERROR));
        }
        if let Some(refusal) = rules_refusal(scope, data.get("rules")) {
            return Err(DbError::BadData(refusal));
        }
        let rules = clean_rules(scope, data.get("rules"));
        data.insert("rules".to_string(), rules);
        Ok(OnCreate::new(create_by))
    }

    /// Each override's rules are checked against its own scope: the rows this update writes.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !update_by.data.contains_key("rules") {
            return Ok(OnUpdate::new(update_by));
        }
        let overrides = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                &mut update_by,
                &select_of(&["_id", "scope"]),
            )
            .await?;
        let scopes: Vec<&'static str> = overrides
            .iter()
            .filter_map(|row| row.get("scope").and_then(Value::as_str))
            .filter_map(|scope| SCOPES.iter().find(|(name, _)| *name == scope))
            .map(|(name, _)| *name)
            .collect();
        for scope in &scopes {
            if let Some(refusal) = rules_refusal(scope, update_by.data.get("rules")) {
                return Err(DbError::BadData(refusal));
            }
        }
        if let Some(scope) = scopes.first() {
            let rules = clean_rules(scope, update_by.data.get("rules"));
            update_by.data.insert("rules".to_string(), rules);
        }
        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rules_refusal_and_clean_rules_validate_every_scope_and_threshold() {
        assert_eq!(rules_refusal("VCenter", None), None);
        assert_eq!(rules_refusal("VCenter", Some(&Value::Null)), None);
        assert_eq!(
            rules_refusal("VCenter", Some(&json!([]))),
            Some(RULES_SHAPE_ERROR.to_string())
        );
        assert_eq!(
            rules_refusal("VCenter", Some(&json!({ "unknownRule": 10 }))),
            Some("\"unknownRule\" is not a VMware health rule.".to_string())
        );
        // Datastore rules are only allowed on VCenter, not Cluster/Host/VirtualMachine
        assert_eq!(
            rules_refusal("Cluster", Some(&json!({ "datastoreWarningPercent": 80 }))),
            Some(RULE_SCOPE_ERROR.to_string())
        );
        assert_eq!(
            rules_refusal(
                "VirtualMachine",
                Some(&json!({ "hostCpuWarningPercent": 80 }))
            ),
            Some(RULE_SCOPE_ERROR.to_string())
        );
        // Period rule refuses null, negative, >30, fractional
        assert_eq!(
            rules_refusal("VCenter", Some(&json!({ "hostEvaluationMinutes": null }))),
            Some(WAIT_ERROR.to_string())
        );
        assert_eq!(
            rules_refusal("VCenter", Some(&json!({ "hostEvaluationMinutes": 31 }))),
            Some(WAIT_ERROR.to_string())
        );
        assert_eq!(
            rules_refusal("VCenter", Some(&json!({ "hostEvaluationMinutes": 2.5 }))),
            Some(WAIT_ERROR.to_string())
        );
        // Percent & Amount rules accept null (Off) and whole numbers in bounds, refuse out-of-bounds
        assert_eq!(
            rules_refusal("VCenter", Some(&json!({ "hostCpuWarningPercent": 101 }))),
            Some(THRESHOLD_ERROR.to_string())
        );
        assert_eq!(
            rules_refusal(
                "VirtualMachine",
                Some(&json!({ "vmSwapOutCriticalKibPerSecond": -1 }))
            ),
            Some(THRESHOLD_ERROR.to_string())
        );
        let valid = json!({
            "hostCpuWarningPercent": 85,
            "datastoreWarningPercent": null,
            "hostEvaluationMinutes": 10,
            "vmSwapOutCriticalKibPerSecond": 512,
            "resourcePoolEvaluationMinutes": 5
        });
        assert_eq!(rules_refusal("VCenter", Some(&valid)), None);

        // clean_rules strips invalid/out-of-scope rules and preserves nulls for non-Period thresholds
        assert_eq!(clean_rules("VCenter", None), json!({}));
        let dirty = json!({
            "hostCpuWarningPercent": 90,
            "datastoreWarningPercent": null,
            "hostEvaluationMinutes": null,
            "vmBalloonedWarningMebibytes": 256,
            "vmCpuReadyWarningPercent": 200
        });
        let cleaned_vc = clean_rules("VCenter", Some(&dirty));
        assert_eq!(
            cleaned_vc,
            json!({
                "hostCpuWarningPercent": 90,
                "datastoreWarningPercent": null,
                "vmBalloonedWarningMebibytes": 256
            })
        );
        let cleaned_vm = clean_rules("VirtualMachine", Some(&dirty));
        assert_eq!(cleaned_vm, json!({ "vmBalloonedWarningMebibytes": 256 }));
        assert_eq!(clean_rules("UnknownScope", Some(&dirty)), json!({}));
    }
}
