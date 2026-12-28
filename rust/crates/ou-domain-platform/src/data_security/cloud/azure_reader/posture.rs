//! Azure Resource Graph posture parsers and ARM detail readers.

use super::*;
use crate::data_security::access::UnreadAccess;
use crate::data_security::cloud::{
    add_posture_warning, normalize_cloud_tags, principal_type, set_fact, set_string_list,
    unique_in_order,
};
use crate::data_security::discovery::CloudStoreRead;
use crate::data_security::kinds::kind;
use ou_domain_core::cloud_savings::azure::is_guid;
use ou_domain_core::cloud_savings::cloud::{CloudError, URI_COMPONENT};
use percent_encoding::utf8_percent_encode;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

pub(super) fn new_store(
    store_kind: &'static str,
    row: &Map<String, Value>,
    name: String,
    posture: Map<String, Value>,
) -> CloudStoreRead {
    let arm_id = text_at(row.get("id"));
    let sub = {
        let s = text_at(row.get("subscriptionId"));
        if s.is_empty() {
            subscription_of(&arm_id)
        } else {
            s
        }
    };
    let region = text_at(row.get("location"));
    CloudStoreRead {
        kind: store_kind,
        provider_resource_id: arm_id,
        name,
        account_number: sub,
        region: (!region.is_empty()).then_some(region),
        tags: Some(normalize_cloud_tags(row.get("tags"))),
        posture,
        access: Vec::new(),
        unread_access: UnreadAccess::default(),
        size_in_bytes: None,
        object_count: None,
    }
}

pub(super) fn is_file_storage(row: &Map<String, Value>) -> bool {
    text_at(row.get("kind")).eq_ignore_ascii_case("filestorage")
}

pub(super) fn storage_network(row: &Map<String, Value>) -> (bool, bool) {
    if public_access_setting(&text_at(row.get("publicNetworkAccess"))) == Some(false) {
        return (false, false);
    }
    let acls = row.get("networkAcls").and_then(Value::as_object);
    let default_action = acls
        .map(|a| text_at(a.get("defaultAction")))
        .unwrap_or_default();
    if !default_action.eq_ignore_ascii_case("deny") {
        return (true, true);
    }
    let ip_rules: Vec<String> = acls
        .and_then(|a| a.get("ipRules"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|r| r.as_object())
                .map(|r| text_at(r.get("value")))
                .filter(|v| !v.is_empty())
                .collect()
        })
        .unwrap_or_default();
    (
        !ip_rules.is_empty(),
        ip_rules.iter().any(|v| is_all_addresses_cidr(v)),
    )
}

pub(super) fn storage_posture(row: &Map<String, Value>, read_at: &str) -> Map<String, Value> {
    let (pub_net, open_all) = storage_network(row);
    let secondary = text_at(row.get("secondaryLocation"));
    let file_storage = is_file_storage(row);
    let mut posture = Map::new();
    posture.insert("readAt".to_string(), Value::String(read_at.to_string()));
    set_fact(
        &mut posture,
        "publicRead",
        if file_storage { Some(false) } else { None },
    );
    set_fact(
        &mut posture,
        "blockPublicAccess",
        Some(flag_at(row.get("allowBlobPublicAccess")) == Some(false)),
    );
    set_fact(&mut posture, "publicNetworkAccess", Some(pub_net));
    set_fact(&mut posture, "openToAllAddresses", Some(open_all));
    set_fact(
        &mut posture,
        "encryptedAtRest",
        Some(flag_at(row.get("blobEncryptionEnabled")) != Some(false)),
    );
    set_fact(
        &mut posture,
        "customerManagedKey",
        Some(text_at(row.get("encryptionKeySource")).eq_ignore_ascii_case("microsoft.keyvault")),
    );
    set_fact(
        &mut posture,
        "encryptionInTransitEnforced",
        flag_at(row.get("supportsHttpsTrafficOnly")),
    );
    let tls = normalize_azure_tls_version(&text_at(row.get("minimumTlsVersion")));
    posture.insert(
        "minimumTlsVersion".to_string(),
        Value::String(if tls.is_empty() {
            "1.0".to_string()
        } else {
            tls
        }),
    );
    set_fact(
        &mut posture,
        "sharedKeyAccess",
        Some(flag_at(row.get("allowSharedKeyAccess")) != Some(false)),
    );
    let sku = text_at(row.get("skuName")).to_lowercase();
    let copied_to = if !GEO_REDUNDANT_SKUS.contains(&sku.as_str()) {
        Some(Vec::new())
    } else if secondary.is_empty() {
        None
    } else {
        Some(vec![secondary])
    };
    set_string_list(&mut posture, "replicationRegions", copied_to);
    if !file_storage {
        set_fact(&mut posture, "softDelete", None);
        set_fact(&mut posture, "versioning", None);
    }
    posture
}

pub(super) fn sql_database_posture(
    server: Option<&Map<String, Value>>,
    read_at: &str,
) -> Map<String, Value> {
    let access = server.and_then(|s| public_access_setting(&text_at(s.get("publicNetworkAccess"))));
    let tls = server
        .map(|s| text_at(s.get("minimalTlsVersion")))
        .unwrap_or_default();
    let mut posture = Map::new();
    posture.insert("readAt".to_string(), Value::String(read_at.to_string()));
    set_fact(&mut posture, "publicNetworkAccess", access);
    set_fact(
        &mut posture,
        "openToAllAddresses",
        if access == Some(false) {
            Some(false)
        } else {
            None
        },
    );
    posture.insert(
        "minimumTlsVersion".to_string(),
        if tls.is_empty() {
            Value::Null
        } else {
            Value::String(normalize_azure_tls_version(&tls))
        },
    );
    set_fact(&mut posture, "encryptedAtRest", None);
    posture
}

pub(super) fn cosmos_backup_retention_days(policy: Option<&Map<String, Value>>) -> Option<f64> {
    let policy = policy?;
    let kind = text_at(policy.get("type")).to_lowercase();
    if kind == "continuous" {
        let tier = policy
            .get("continuousModeProperties")
            .and_then(Value::as_object)
            .map(|c| text_at(c.get("tier")).to_lowercase())
            .unwrap_or_default();
        return Some(if tier == "continuous7days" { 7.0 } else { 30.0 });
    }
    if kind == "periodic" {
        let hours = policy
            .get("periodicModeProperties")
            .and_then(Value::as_object)
            .and_then(|p| number_or_null(p.get("backupRetentionIntervalInHours")))?;
        return Some(((hours / 24.0) * 100.0).round() / 100.0);
    }
    None
}

pub(super) fn cosmos_posture(row: &Map<String, Value>, read_at: &str) -> Map<String, Value> {
    let disabled = public_access_setting(&text_at(row.get("publicNetworkAccess"))) == Some(false);
    let ip_rules: Vec<String> = row
        .get("ipRules")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_object)
                .map(|o| text_at(o.get("ipAddressOrRange")))
                .filter(|v| !v.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let network_filtered = flag_at(row.get("isVirtualNetworkFilterEnabled")) == Some(true);
    let policy = row.get("backupPolicy").and_then(Value::as_object);
    let backup_type = policy
        .map(|p| text_at(p.get("type")).to_lowercase())
        .unwrap_or_default();
    let location = normalize_location(&text_at(row.get("location")));
    let tls = text_at(row.get("minimalTlsVersion"));
    let retention = cosmos_backup_retention_days(policy);

    let mut posture = Map::new();
    posture.insert("readAt".to_string(), Value::String(read_at.to_string()));
    set_fact(
        &mut posture,
        "publicNetworkAccess",
        Some(!disabled && (!ip_rules.is_empty() || !network_filtered)),
    );
    set_fact(
        &mut posture,
        "openToAllAddresses",
        Some(
            !disabled
                && ((ip_rules.is_empty() && !network_filtered)
                    || ip_rules.iter().any(|v| is_all_addresses_cidr(v))),
        ),
    );
    set_fact(
        &mut posture,
        "sharedKeyAccess",
        Some(flag_at(row.get("disableLocalAuth")) != Some(true)),
    );
    set_fact(
        &mut posture,
        "pointInTimeRecovery",
        if backup_type.is_empty() {
            None
        } else {
            Some(backup_type == "continuous")
        },
    );
    set_fact(
        &mut posture,
        "customerManagedKey",
        Some(!text_at(row.get("keyVaultKeyUri")).is_empty()),
    );
    let repl = unique_in_order(
        row.get("locations")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_object)
                    .map(|o| normalize_location(&text_at(o.get("locationName"))))
                    .filter(|r| !r.is_empty() && *r != location)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default(),
    );
    set_string_list(&mut posture, "replicationRegions", Some(repl));
    let retention_days = match retention {
        Some(days) if days.fract() == 0.0 && days.abs() < 1e15 => json!(days as i64),
        Some(days) => json!(days),
        None => Value::Null,
    };
    posture.insert("backupRetentionDays".to_string(), retention_days);
    if !tls.is_empty() {
        posture.insert(
            "minimumTlsVersion".to_string(),
            Value::String(normalize_azure_tls_version(&tls)),
        );
    }
    posture
}

pub(super) fn flexible_server_posture(
    row: &Map<String, Value>,
    read_at: &str,
) -> Map<String, Value> {
    let access = public_access_setting(&text_at(row.get("serverPublicNetworkAccess")));
    let mut posture = Map::new();
    posture.insert("readAt".to_string(), Value::String(read_at.to_string()));
    set_fact(&mut posture, "publicNetworkAccess", access);
    set_fact(
        &mut posture,
        "openToAllAddresses",
        if access == Some(false) {
            Some(false)
        } else {
            None
        },
    );
    match number_or_null(row.get("backupRetentionDays")) {
        Some(days) if days.fract() == 0.0 => {
            posture.insert("backupRetentionDays".to_string(), json!(days as i64));
        }
        Some(days) => {
            posture.insert("backupRetentionDays".to_string(), json!(days));
        }
        None => {
            posture.insert("backupRetentionDays".to_string(), Value::Null);
        }
    }
    set_fact(
        &mut posture,
        "customerManagedKey",
        Some(text_at(row.get("dataEncryptionType")).eq_ignore_ascii_case("azurekeyvault")),
    );
    posture
}

pub(super) fn build_drafts(rows: &[Value], read_at: &str) -> Vec<AzureStoreDraft> {
    let mut servers: HashMap<String, Map<String, Value>> = HashMap::new();
    for raw in rows {
        let Some(row) = raw.as_object() else {
            continue;
        };
        if text_at(row.get("type")).eq_ignore_ascii_case(SQL_SERVER_TYPE) {
            servers.insert(text_at(row.get("id")).to_lowercase(), row.clone());
        }
    }

    let mut drafts = Vec::new();
    for raw in rows {
        let Some(row) = raw.as_object() else {
            continue;
        };
        let arm_id = text_at(row.get("id"));
        let rtype = text_at(row.get("type")).to_lowercase();
        if arm_id.is_empty() {
            continue;
        }
        let name = {
            let n = text_at(row.get("name"));
            if n.is_empty() {
                last_segment(&arm_id)
            } else {
                n
            }
        };
        let sub = {
            let s = text_at(row.get("subscriptionId"));
            if s.is_empty() {
                subscription_of(&arm_id)
            } else {
                s
            }
        };
        let id_key = arm_id.to_lowercase();
        match rtype.as_str() {
            STORAGE_TYPE => drafts.push(AzureStoreDraft {
                resource_type: rtype,
                read: new_store(
                    kind::AZURE_STORAGE_ACCOUNT,
                    row,
                    name,
                    storage_posture(row, read_at),
                ),
                row: row.clone(),
                arm_id,
                id_key,
                subscription_id: sub,
                server: None,
                server_key: None,
                containers: None,
                cosmos_roles: None,
            }),
            SQL_DATABASE_TYPE => {
                let db_name = last_segment(&arm_id);
                let Some(server_idx) = arm_id.to_ascii_lowercase().rfind("/databases/") else {
                    continue;
                };
                if db_name.eq_ignore_ascii_case("master") {
                    continue;
                }
                let server_id = &arm_id[..server_idx];
                let server_key = server_id.to_lowercase();
                let server = servers.get(&server_key).cloned();
                let full_name = format!("{}/{db_name}", last_segment(server_id));
                let mut read = new_store(
                    kind::AZURE_SQL_DATABASE,
                    row,
                    full_name,
                    sql_database_posture(server.as_ref(), read_at),
                );
                if server.is_none() {
                    add_posture_warning(
                        &mut read.posture,
                        "Its server's settings were not listed.".to_string(),
                        None,
                    );
                }
                drafts.push(AzureStoreDraft {
                    resource_type: rtype,
                    row: row.clone(),
                    arm_id,
                    id_key,
                    subscription_id: sub,
                    read,
                    server,
                    server_key: Some(server_key),
                    containers: None,
                    cosmos_roles: None,
                });
            }
            COSMOS_TYPE => drafts.push(AzureStoreDraft {
                resource_type: rtype,
                read: new_store(
                    kind::AZURE_COSMOSDB_ACCOUNT,
                    row,
                    name,
                    cosmos_posture(row, read_at),
                ),
                row: row.clone(),
                arm_id,
                id_key,
                subscription_id: sub,
                server: None,
                server_key: None,
                containers: None,
                cosmos_roles: None,
            }),
            POSTGRES_TYPE | MYSQL_TYPE => {
                let store_kind = if rtype == POSTGRES_TYPE {
                    kind::AZURE_POSTGRESQL_SERVER
                } else {
                    kind::AZURE_MYSQL_SERVER
                };
                drafts.push(AzureStoreDraft {
                    resource_type: rtype,
                    read: new_store(store_kind, row, name, flexible_server_posture(row, read_at)),
                    row: row.clone(),
                    arm_id,
                    id_key,
                    subscription_id: sub,
                    server: None,
                    server_key: None,
                    containers: None,
                    cosmos_roles: None,
                });
            }
            _ => {}
        }
    }
    drafts
}

pub(super) fn has_cosmos_data_roles(row: &Map<String, Value>) -> bool {
    if !text_at(row.get("kind")).eq_ignore_ascii_case("globaldocumentdb") {
        return false;
    }
    let has_non_sql = row
        .get("capabilities")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter().any(|raw| {
                let name = raw
                    .as_object()
                    .map(|o| text_at(o.get("name")).to_lowercase())
                    .unwrap_or_default();
                COSMOS_NON_SQL_CAPABILITIES.contains(&name.as_str())
            })
        });
    !has_non_sql
}

pub(super) async fn read_containers(
    arm: &ArmClient<'_>,
    account_id: &str,
) -> Result<Listed<AzureContainer>, CallErr> {
    let url = arm.management_url(
        account_id,
        "/blobServices/default/containers",
        STORAGE_API_VERSION,
    )?;
    let listed = arm.list_all(url, "blob containers request").await?;
    let items = listed
        .items
        .into_iter()
        .filter_map(|item| {
            let name = text_at(item.get("name"));
            if name.is_empty() {
                return None;
            }
            let public_access = item
                .get("properties")
                .and_then(Value::as_object)
                .map(|p| text_at(p.get("publicAccess")))
                .unwrap_or_default();
            Some(AzureContainer {
                name,
                public_access,
            })
        })
        .collect();
    Ok(Listed {
        items,
        is_whole: listed.is_whole,
    })
}

pub(super) async fn read_blob_service(
    arm: &ArmClient<'_>,
    account_id: &str,
) -> Result<(bool, bool), CallErr> {
    let url = arm.management_url(account_id, "/blobServices/default", STORAGE_API_VERSION)?;
    let resp = arm.get_json(&url, "blob service request").await?;
    let props = resp.get("properties").and_then(Value::as_object);
    let soft_delete = props
        .and_then(|p| p.get("deleteRetentionPolicy"))
        .and_then(Value::as_object)
        .and_then(|d| flag_at(d.get("enabled")))
        == Some(true)
        && props
            .and_then(|p| p.get("containerDeleteRetentionPolicy"))
            .and_then(Value::as_object)
            .and_then(|d| flag_at(d.get("enabled")))
            == Some(true);
    let versioning = props.and_then(|p| flag_at(p.get("isVersioningEnabled"))) == Some(true);
    Ok((soft_delete, versioning))
}

/// Whether a rule lets every address in; none when no rule that was read does and not all were.
pub(super) async fn read_firewall_open_to_all(
    arm: &ArmClient<'_>,
    server_id: &str,
    api_version: &str,
) -> Result<Option<bool>, CallErr> {
    let url = arm.management_url(server_id, "/firewallRules", api_version)?;
    let listed = arm.list_all(url, "firewall rules request").await?;
    let is_open = listed.items.iter().any(|rule| {
        let props = rule.get("properties").and_then(Value::as_object);
        let start = props
            .map(|p| text_at(p.get("startIpAddress")))
            .unwrap_or_default();
        let end = props
            .map(|p| text_at(p.get("endIpAddress")))
            .unwrap_or_default();
        is_all_addresses_range(&start, &end)
    });
    Ok((is_open || listed.is_whole).then_some(is_open))
}

pub(super) async fn read_transparent_data_encryption(
    arm: &ArmClient<'_>,
    database_id: &str,
) -> Result<bool, CallErr> {
    let url = arm.management_url(
        database_id,
        "/transparentDataEncryption/current",
        SQL_API_VERSION,
    )?;
    let resp = arm
        .get_json(&url, "transparent data encryption request")
        .await?;
    let state = resp
        .get("properties")
        .and_then(Value::as_object)
        .map(|p| text_at(p.get("state")))
        .unwrap_or_default();
    Ok(state.eq_ignore_ascii_case("enabled"))
}

pub(super) async fn read_cosmos_role_assignments(
    arm: &ArmClient<'_>,
    account_id: &str,
) -> Result<Listed<AzureCosmosRoleAssignment>, CallErr> {
    let url = arm.management_url(account_id, "/sqlRoleAssignments", COSMOS_API_VERSION)?;
    let listed = arm
        .list_all(url, "Cosmos DB role assignments request")
        .await?;
    let items = listed
        .items
        .into_iter()
        .filter_map(|item| {
            let props = item.get("properties").and_then(Value::as_object)?;
            let role_id = last_segment(&text_at(props.get("roleDefinitionId"))).to_lowercase();
            let principal_id = text_at(props.get("principalId"));
            let scope = text_at(props.get("scope"));
            if role_id.is_empty() || principal_id.is_empty() {
                None
            } else {
                Some(AzureCosmosRoleAssignment {
                    role_id,
                    principal_id,
                    scope,
                })
            }
        })
        .collect();
    Ok(Listed {
        items,
        is_whole: listed.is_whole,
    })
}

pub(super) fn scope_key_of(scope: &str) -> String {
    let mut trimmed = scope;
    while trimmed.len() > 1 && trimmed.ends_with('/') {
        trimmed = &trimmed[..trimmed.len() - 1];
    }
    trimmed.to_lowercase()
}

pub(super) async fn read_role_assignments(
    arm: &ArmClient<'_>,
    subscription_id: &str,
) -> Result<Listed<AzureRoleAssignment>, CallErr> {
    if !is_guid(subscription_id.trim()) {
        return Err(CallErr::Cloud(CloudError::settings(
            "Subscription ID must be a GUID.",
        )));
    }
    let encoded = utf8_percent_encode(subscription_id.trim(), URI_COMPONENT);
    let url = format!(
        "{}/subscriptions/{encoded}/providers/Microsoft.Authorization/roleAssignments?api-version={ROLE_ASSIGNMENTS_API_VERSION}",
        arm.management
    );
    let listed = arm.list_all(url, "role assignments request").await?;
    let mut items = Vec::new();
    for item in listed.items {
        let Some(props) = item.get("properties").and_then(Value::as_object) else {
            continue;
        };
        let role_id = last_segment(&text_at(props.get("roleDefinitionId"))).to_lowercase();
        let principal_id = text_at(props.get("principalId"));
        let scope = text_at(props.get("scope"));
        if !role_id.is_empty() && !principal_id.is_empty() && !scope.is_empty() {
            let scope_key = scope_key_of(&scope);
            items.push(AzureRoleAssignment {
                role_id,
                principal_id,
                principal_type: text_at(props.get("principalType")),
                scope,
                scope_key,
            });
        }
    }
    Ok(Listed {
        items,
        is_whole: listed.is_whole,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ScopeRelation {
    At,
    Above,
    Below,
}

pub(super) fn scope_relation(store_key: &str, scope_key: &str) -> Option<ScopeRelation> {
    if scope_key == store_key {
        return Some(ScopeRelation::At);
    }
    if scope_key == "/"
        || scope_key.starts_with("/providers/microsoft.management/managementgroups/")
        || store_key.starts_with(&format!("{scope_key}/"))
    {
        return Some(ScopeRelation::Above);
    }
    if scope_key.starts_with(&format!("{store_key}/")) {
        return Some(ScopeRelation::Below);
    }
    None
}

pub(super) fn describe_scope(scope: &str) -> String {
    let parts: Vec<&str> = scope.split('/').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return "the root scope".to_string();
    }
    let lowered: Vec<String> = parts.iter().map(|p| p.to_lowercase()).collect();
    if let Some(group_idx) = lowered.iter().position(|p| p == "managementgroups") {
        if lowered[0] == "providers" {
            return format!(
                "management group {}",
                parts.get(group_idx + 1).copied().unwrap_or("")
            )
            .trim()
            .to_string();
        }
    }
    if lowered[0] == "subscriptions" && parts.len() == 2 {
        return format!("subscription {}", parts[1]);
    }
    if lowered[0] == "subscriptions"
        && lowered.get(2).map(String::as_str) == Some("resourcegroups")
        && parts.len() == 4
    {
        return format!("resource group {}", parts[3]);
    }
    let prev = if parts.len() >= 2 {
        parts[parts.len() - 2]
    } else {
        ""
    };
    let last = parts[parts.len() - 1];
    format!("{prev} {last}").trim().to_string()
}

pub(super) fn principal_type_of(value: &str) -> &'static str {
    match value.to_lowercase().as_str() {
        "user" => principal_type::USER,
        "group" | "foreigngroup" => principal_type::GROUP,
        _ => principal_type::SERVICE_PRINCIPAL,
    }
}

pub(super) fn entra_principal_type(value: &str) -> &'static str {
    match value.to_lowercase().as_str() {
        "group" => principal_type::GROUP,
        "application" => principal_type::SERVICE_PRINCIPAL,
        _ => principal_type::USER,
    }
}

pub(super) fn is_public_container_access(value: &str) -> bool {
    matches!(value.to_lowercase().as_str(), "blob" | "container")
}
