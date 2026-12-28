//! Azure store composition and subscription-level data security orchestrator.

use super::posture::*;
use super::*;
use crate::data_security::access::{level, AccessEntry};
use crate::data_security::cloud::{
    add_posture_warning, found_or_unknown, keep_entries, principal_type, set_fact, set_string_list,
    unique_in_order, CloudDataSecurityReadResult, DEFAULT_MAX_DURATION_SECS, DEFAULT_MAX_REQUESTS,
};
use chrono::SecondsFormat;
use futures::stream::{self, StreamExt};
use ou_domain_core::cloud_costs::records::{ReadBudget, CLOUD_MAX_ORGANIZATION_ACCOUNTS};
use ou_domain_core::cloud_reads::azure_subscriptions::{
    is_in_use, not_read_warning, part_by_access,
};
use ou_domain_core::cloud_savings::azure::{
    explain_expired_secret, is_guid, is_tenant, list_azure_subscriptions,
    query_azure_resource_graph, sign_in,
};
use ou_domain_core::cloud_savings::cloud::{CloudError, ConnectionSettings};
use ou_domain_core::cloud_savings::clouds::Clouds;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

// How what grants access to a store begins to be named ([`AccessEntry::granted_via`]).
const ANONYMOUS_ACCESS: &str = "Anonymous access: ";
const ROLE_ASSIGNMENT: &str = "Role assignment: ";
const COSMOS_DATA_ROLE: &str = "Cosmos DB data role: ";
const ENTRA_ADMIN: &str = "Microsoft Entra admin ";
const SQL_ADMIN_LOGIN: &str = "SQL administrator login ";

fn collect_external_network_shares(draft: &AzureStoreDraft, ours: &HashSet<String>) -> Vec<String> {
    let mut external: Vec<String> = Vec::new();
    let mut rows_to_check: Vec<&Map<String, Value>> = vec![&draft.row];
    if let Some(ref srv) = draft.server {
        rows_to_check.push(srv);
    }
    for row in rows_to_check {
        if let Some(arr) = row
            .get("privateEndpointConnections")
            .and_then(Value::as_array)
        {
            for raw in arr {
                let props = raw
                    .as_object()
                    .and_then(|o| o.get("properties"))
                    .and_then(Value::as_object);
                let status = props
                    .and_then(|p| p.get("privateLinkServiceConnectionState"))
                    .and_then(Value::as_object)
                    .map(|s| text_at(s.get("status")).to_lowercase())
                    .unwrap_or_default();
                let sub = props
                    .and_then(|p| p.get("privateEndpoint"))
                    .and_then(Value::as_object)
                    .map(|e| subscription_of(&text_at(e.get("id"))).to_lowercase())
                    .unwrap_or_default();
                if status == "approved" && is_guid(&sub) && !ours.contains(&sub) {
                    external.push(format!("subscription {sub}"));
                }
            }
        }
    }
    let own_tenant = text_at(draft.row.get("tenantId")).to_lowercase();
    if let Some(rules) = draft
        .row
        .get("networkAcls")
        .and_then(Value::as_object)
        .and_then(|a| a.get("resourceAccessRules"))
        .and_then(Value::as_array)
    {
        for raw in rules {
            let Some(rule) = raw.as_object() else {
                continue;
            };
            let tenant = text_at(rule.get("tenantId")).to_lowercase();
            if is_guid(&tenant) && is_guid(&own_tenant) && tenant != own_tenant {
                external.push(format!("tenant {tenant}"));
                continue;
            }
            let sub = subscription_of(&text_at(rule.get("resourceId"))).to_lowercase();
            if is_guid(&sub) && !ours.contains(&sub) {
                external.push(format!("subscription {sub}"));
            }
        }
    }
    external
}

fn apply_storage_public_containers(draft: &mut AzureStoreDraft, entries: &mut Vec<AccessEntry>) {
    if draft.resource_type != STORAGE_TYPE {
        return;
    }
    let blocked = draft
        .read
        .posture
        .get("blockPublicAccess")
        .and_then(Value::as_bool)
        == Some(true);
    if is_file_storage(&draft.row) || blocked {
        set_fact(&mut draft.read.posture, "publicRead", Some(false));
    } else if let Some(ref containers) = draft.containers {
        let open: Vec<&AzureContainer> = containers
            .items
            .iter()
            .filter(|c| is_public_container_access(&c.public_access))
            .collect();
        set_fact(
            &mut draft.read.posture,
            "publicRead",
            (!open.is_empty() || containers.is_whole).then_some(!open.is_empty()),
        );
        if !containers.is_whole {
            draft.read.unread_access.add(&[ANONYMOUS_ACCESS]);
        }
        if !open.is_empty() {
            let named: Vec<String> = open
                .iter()
                .take(MAX_NAMED_CONTAINERS)
                .map(|c| format!("{} ({})", c.name, c.public_access))
                .collect();
            let more = open.len().saturating_sub(named.len());
            let suffix = if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            };
            draft.read.posture.insert(
                "publicReason".to_string(),
                Value::String(format!(
                    "Anonymous read access is on for containers {}{suffix}.",
                    named.join(", ")
                )),
            );
            for c in open.into_iter().take(MAX_PUBLIC_CONTAINER_ENTRIES) {
                entries.push(AccessEntry {
                    principal: "Anonymous".to_string(),
                    principal_name: Some("Anyone on the internet".to_string()),
                    principal_type: principal_type::PUBLIC.to_string(),
                    access_level: level::READ.to_string(),
                    granted_via: format!(
                        "{ANONYMOUS_ACCESS}container {} ({})",
                        c.name, c.public_access
                    ),
                    is_external: true,
                    is_public: true,
                    last_used_at: None,
                    is_unused: false,
                });
            }
        }
    } else {
        set_fact(&mut draft.read.posture, "publicRead", None);
        draft.read.unread_access.add(&[ANONYMOUS_ACCESS]);
    }
}

/// What `scope` names below the resource whose id is `id_key` in lower case, as Azure wrote it.
/// Found by its parts: a letter may take more bytes in lower case than as it was written.
pub(super) fn below<'a>(scope: &'a str, id_key: &str) -> Option<&'a str> {
    let is_below = scope.to_lowercase().starts_with(&format!("{id_key}/"));
    let parts = id_key.split('/').count();
    scope.splitn(parts + 1, '/').nth(parts).filter(|_| is_below)
}

/// Adds whom roles and a database's administrators let reach the store. Returns whether that
/// could be read of everybody who may be from outside.
fn apply_rbac_and_database_access(
    draft: &mut AzureStoreDraft,
    assignments_by_sub: &HashMap<String, Option<Listed<AzureRoleAssignment>>>,
    principal_types: &HashMap<String, String>,
    entries: &mut Vec<AccessEntry>,
    external: &mut Vec<String>,
) -> bool {
    let mut is_everybody_known = true;
    if draft.resource_type == STORAGE_TYPE || draft.resource_type == COSMOS_TYPE {
        let listed = assignments_by_sub
            .get(&draft.subscription_id.to_lowercase())
            .and_then(Option::as_ref);
        if listed.is_none_or(|assignments| !assignments.is_whole) {
            is_everybody_known = false;
            draft.read.unread_access.add(&[ROLE_ASSIGNMENT]);
            let line = match listed {
                Some(_) => warning_of_part(ROLE_ASSIGNMENTS_API),
                None => format!("Could not read its {}.", ROLE_ASSIGNMENTS_API.what),
            };
            add_posture_warning(&mut draft.read.posture, line, None);
        }
        if let Some(assignments) = listed {
            let keys_usable = draft
                .read
                .posture
                .get("sharedKeyAccess")
                .and_then(Value::as_bool)
                != Some(false);
            for a in &assignments.items {
                let Some(role) = azure_data_role(&a.role_id) else {
                    continue;
                };
                if role.kind != draft.read.kind || (role.through_keys && !keys_usable) {
                    continue;
                }
                let Some(rel) = scope_relation(&draft.id_key, &a.scope_key) else {
                    continue;
                };
                let where_text = match rel {
                    ScopeRelation::At => String::new(),
                    ScopeRelation::Above => {
                        format!(" (inherited from {})", describe_scope(&a.scope))
                    }
                    ScopeRelation::Below => format!(" (on {})", describe_scope(&a.scope)),
                };
                let foreign = a.principal_type.eq_ignore_ascii_case("foreigngroup");
                entries.push(AccessEntry {
                    principal: a.principal_id.clone(),
                    principal_name: None,
                    principal_type: principal_type_of(&a.principal_type).to_string(),
                    access_level: role.level.to_string(),
                    granted_via: format!(
                        "{ROLE_ASSIGNMENT}{}{where_text}{}",
                        role.name,
                        if role.through_keys {
                            ", through the account keys"
                        } else {
                            ""
                        }
                    ),
                    is_external: foreign,
                    is_public: false,
                    last_used_at: None,
                    is_unused: false,
                });
                if foreign {
                    external.push(format!("group {} of another tenant", a.principal_id));
                }
            }
        }
    }

    if draft.resource_type == COSMOS_TYPE {
        let is_whole = draft
            .cosmos_roles
            .as_ref()
            .is_some_and(|roles| roles.is_whole);
        if has_cosmos_data_roles(&draft.row) && !is_whole {
            draft.read.unread_access.add(&[COSMOS_DATA_ROLE]);
        }
        if let Some(ref cosmos_roles) = draft.cosmos_roles {
            for a in &cosmos_roles.items {
                let known = cosmos_data_role(&a.role_id);
                let where_text = below(&a.scope, &draft.id_key)
                    .map(|part| format!(" (on {part})"))
                    .unwrap_or_default();
                let ptype = principal_types
                    .get(&a.principal_id.to_lowercase())
                    .map(String::as_str)
                    .unwrap_or("");
                entries.push(AccessEntry {
                    principal: a.principal_id.clone(),
                    principal_name: None,
                    principal_type: principal_type_of(ptype).to_string(),
                    access_level: known.map_or(level::READ, |(_, l)| l).to_string(),
                    granted_via: format!(
                        "{COSMOS_DATA_ROLE}{}{where_text}",
                        known
                            .map(|(n, _)| n.to_string())
                            .unwrap_or_else(|| format!("custom role {}", a.role_id))
                    ),
                    is_external: false,
                    is_public: false,
                    last_used_at: None,
                    is_unused: false,
                });
            }
        }
    }

    if draft.resource_type == SQL_DATABASE_TYPE {
        if let Some(ref server) = draft.server {
            let server_name = {
                let n = text_at(server.get("name"));
                if n.is_empty() {
                    last_segment(&text_at(server.get("id")))
                } else {
                    n
                }
            };
            let admin = server.get("administrators").and_then(Value::as_object);
            let sid = admin.map(|a| text_at(a.get("sid"))).unwrap_or_default();
            let login = admin.map(|a| text_at(a.get("login"))).unwrap_or_default();
            if !sid.is_empty() || !login.is_empty() {
                let admin_tenant = admin
                    .map(|a| text_at(a.get("tenantId")))
                    .unwrap_or_default();
                let srv_tenant = text_at(server.get("tenantId"));
                let foreign = is_guid(&admin_tenant)
                    && is_guid(&srv_tenant)
                    && !admin_tenant.eq_ignore_ascii_case(&srv_tenant);
                let ptype = admin
                    .map(|a| entra_principal_type(&text_at(a.get("principalType"))))
                    .unwrap_or(principal_type::USER);
                entries.push(AccessEntry {
                    principal: if sid.is_empty() { login.clone() } else { sid },
                    principal_name: (!login.is_empty()).then_some(login),
                    principal_type: ptype.to_string(),
                    access_level: level::ADMIN.to_string(),
                    granted_via: format!("{ENTRA_ADMIN}of server {server_name}"),
                    is_external: foreign,
                    is_public: false,
                    last_used_at: None,
                    is_unused: false,
                });
                if foreign {
                    external.push(format!("tenant {}", admin_tenant.to_lowercase()));
                }
            }
            let sql_login = text_at(server.get("administratorLogin"));
            let aad_only =
                admin.and_then(|a| flag_at(a.get("azureADOnlyAuthentication"))) == Some(true);
            if !sql_login.is_empty() && !aad_only {
                entries.push(AccessEntry {
                    principal: sql_login.clone(),
                    principal_name: Some(sql_login),
                    principal_type: principal_type::USER.to_string(),
                    access_level: level::ADMIN.to_string(),
                    granted_via: format!("{SQL_ADMIN_LOGIN}of server {server_name}"),
                    is_external: false,
                    is_public: false,
                    last_used_at: None,
                    is_unused: false,
                });
            }
        } else {
            is_everybody_known = false;
            draft
                .read
                .unread_access
                .add(&[ENTRA_ADMIN, SQL_ADMIN_LOGIN]);
        }
    }

    if draft.resource_type == POSTGRES_TYPE || draft.resource_type == MYSQL_TYPE {
        let login = text_at(draft.row.get("administratorLogin"));
        if !login.is_empty()
            && !text_at(draft.row.get("passwordAuth")).eq_ignore_ascii_case("disabled")
        {
            entries.push(AccessEntry {
                principal: login.clone(),
                principal_name: Some(login),
                principal_type: principal_type::USER.to_string(),
                access_level: level::ADMIN.to_string(),
                granted_via: "Administrator login".to_string(),
                is_external: false,
                is_public: false,
                last_used_at: None,
                is_unused: false,
            });
        }
    }
    is_everybody_known
}

pub(super) fn compose_store(
    draft: &mut AzureStoreDraft,
    assignments_by_sub: &HashMap<String, Option<Listed<AzureRoleAssignment>>>,
    principal_types: &HashMap<String, String>,
    ours: &HashSet<String>,
) {
    let mut entries: Vec<AccessEntry> = Vec::new();
    let mut external = collect_external_network_shares(draft, ours);
    apply_storage_public_containers(draft, &mut entries);
    let is_everybody_known = apply_rbac_and_database_access(
        draft,
        assignments_by_sub,
        principal_types,
        &mut entries,
        &mut external,
    );

    draft.read.access = keep_entries(&mut draft.read.posture, entries, AccessEntry::key);
    set_string_list(
        &mut draft.read.posture,
        "sharedWithExternal",
        found_or_unknown(unique_in_order(external), is_everybody_known),
    );
}

enum AzureDetailUpdate {
    Containers(usize, Option<Listed<AzureContainer>>, Option<String>),
    BlobService(usize, Option<(bool, bool)>, Option<String>),
    SqlEncryption(usize, Option<bool>, Option<String>),
    FlexFirewall(usize, Option<bool>, Option<String>),
    CosmosRoles(
        usize,
        Option<Listed<AzureCosmosRoleAssignment>>,
        Option<String>,
    ),
    SqlServerFirewall(Vec<usize>, Option<bool>),
    RoleAssignments(String, Option<Listed<AzureRoleAssignment>>),
}

enum AzureDetailSpec {
    Containers(usize, String, String),
    BlobService(usize, String, String),
    SqlEncryption(usize, String, String),
    FlexFirewall(usize, String, String, AzureReadApi, &'static str),
    CosmosRoles(usize, String, String),
    SqlServerFirewall(Vec<usize>, String, String),
    RoleAssignments(String),
}

fn build_azure_detail_specs(
    drafts: &[AzureStoreDraft],
    detail_count: usize,
    subscription_ids: &[String],
) -> Vec<AzureDetailSpec> {
    let mut specs: Vec<AzureDetailSpec> = Vec::new();
    let mut sql_by_server: HashMap<String, (String, String, Vec<usize>)> = HashMap::new();

    for (idx, draft) in drafts.iter().take(detail_count).enumerate() {
        let store_name = draft.read.name.clone();
        if draft.resource_type == STORAGE_TYPE && !is_file_storage(&draft.row) {
            let blocked = draft
                .read
                .posture
                .get("blockPublicAccess")
                .and_then(Value::as_bool)
                == Some(true);
            if !blocked {
                specs.push(AzureDetailSpec::Containers(
                    idx,
                    draft.arm_id.clone(),
                    store_name.clone(),
                ));
            }
            specs.push(AzureDetailSpec::BlobService(
                idx,
                draft.arm_id.clone(),
                store_name.clone(),
            ));
        }
        if draft.resource_type == SQL_DATABASE_TYPE {
            specs.push(AzureDetailSpec::SqlEncryption(
                idx,
                draft.arm_id.clone(),
                store_name.clone(),
            ));
            if let (Some(ref server), Some(ref server_key)) = (&draft.server, &draft.server_key) {
                if draft
                    .read
                    .posture
                    .get("publicNetworkAccess")
                    .and_then(Value::as_bool)
                    != Some(false)
                {
                    let srv_id = text_at(server.get("id"));
                    let srv_name = {
                        let n = text_at(server.get("name"));
                        if n.is_empty() {
                            last_segment(&srv_id)
                        } else {
                            n
                        }
                    };
                    sql_by_server
                        .entry(server_key.clone())
                        .or_insert_with(|| (srv_id, srv_name, Vec::new()))
                        .2
                        .push(idx);
                }
            }
        }
        if (draft.resource_type == POSTGRES_TYPE || draft.resource_type == MYSQL_TYPE)
            && draft
                .read
                .posture
                .get("publicNetworkAccess")
                .and_then(Value::as_bool)
                != Some(false)
        {
            let (api, ver) = if draft.resource_type == POSTGRES_TYPE {
                (POSTGRES_FIREWALL_API, POSTGRES_API_VERSION)
            } else {
                (MYSQL_FIREWALL_API, MYSQL_API_VERSION)
            };
            specs.push(AzureDetailSpec::FlexFirewall(
                idx,
                draft.arm_id.clone(),
                store_name.clone(),
                api,
                ver,
            ));
        }
        if draft.resource_type == COSMOS_TYPE && has_cosmos_data_roles(&draft.row) {
            specs.push(AzureDetailSpec::CosmosRoles(
                idx,
                draft.arm_id.clone(),
                store_name,
            ));
        }
    }
    for (_, (srv_id, srv_name, indices)) in sql_by_server {
        specs.push(AzureDetailSpec::SqlServerFirewall(
            indices, srv_id, srv_name,
        ));
    }
    for sub_id in subscription_ids {
        specs.push(AzureDetailSpec::RoleAssignments(sub_id.clone()));
    }
    specs
}

fn detail_warning_for(api: AzureReadApi, budget_spent: bool) -> String {
    if budget_spent {
        "Some of its settings were not read this time: the read reached its limit.".to_string()
    } else {
        format!("Could not read its {}.", api.what)
    }
}

/// The warning of a store that a list is longer of than one read follows.
fn warning_of_part(api: AzureReadApi) -> String {
    format!("Could not read all of its {}.", api.what)
}

async fn run_azure_detail_specs(
    arm: &ArmClient<'_>,
    issues: &AzureReadIssues,
    specs: Vec<AzureDetailSpec>,
) -> Vec<Result<AzureDetailUpdate, CloudError>> {
    stream::iter(specs)
        .map(|spec| async move {
            match spec {
                AzureDetailSpec::Containers(idx, arm_id, name) => {
                    match attempt(issues, CONTAINERS_API, &name, || {
                        read_containers(arm, &arm_id)
                    })
                    .await?
                    {
                        Attempted::Ok(v) => {
                            let warning = (!v.is_whole).then(|| warning_of_part(CONTAINERS_API));
                            Ok(AzureDetailUpdate::Containers(idx, Some(v), warning))
                        }
                        Attempted::Failed { budget_spent } => Ok(AzureDetailUpdate::Containers(
                            idx,
                            None,
                            Some(detail_warning_for(CONTAINERS_API, budget_spent)),
                        )),
                    }
                }
                AzureDetailSpec::BlobService(idx, arm_id, name) => {
                    match attempt(issues, BLOB_SERVICE_API, &name, || {
                        read_blob_service(arm, &arm_id)
                    })
                    .await?
                    {
                        Attempted::Ok(v) => Ok(AzureDetailUpdate::BlobService(idx, Some(v), None)),
                        Attempted::Failed { budget_spent } => Ok(AzureDetailUpdate::BlobService(
                            idx,
                            None,
                            Some(detail_warning_for(BLOB_SERVICE_API, budget_spent)),
                        )),
                    }
                }
                AzureDetailSpec::SqlEncryption(idx, arm_id, name) => {
                    match attempt(issues, SQL_ENCRYPTION_API, &name, || {
                        read_transparent_data_encryption(arm, &arm_id)
                    })
                    .await?
                    {
                        Attempted::Ok(v) => {
                            Ok(AzureDetailUpdate::SqlEncryption(idx, Some(v), None))
                        }
                        Attempted::Failed { budget_spent } => Ok(AzureDetailUpdate::SqlEncryption(
                            idx,
                            None,
                            Some(detail_warning_for(SQL_ENCRYPTION_API, budget_spent)),
                        )),
                    }
                }
                AzureDetailSpec::FlexFirewall(idx, arm_id, name, api, ver) => {
                    match attempt(issues, api, &name, || {
                        read_firewall_open_to_all(arm, &arm_id, ver)
                    })
                    .await?
                    {
                        Attempted::Ok(v) => {
                            let warning = v.is_none().then(|| warning_of_part(api));
                            Ok(AzureDetailUpdate::FlexFirewall(idx, v, warning))
                        }
                        Attempted::Failed { budget_spent } => Ok(AzureDetailUpdate::FlexFirewall(
                            idx,
                            None,
                            Some(detail_warning_for(api, budget_spent)),
                        )),
                    }
                }
                AzureDetailSpec::CosmosRoles(idx, arm_id, name) => {
                    match attempt(issues, COSMOS_ROLES_API, &name, || {
                        read_cosmos_role_assignments(arm, &arm_id)
                    })
                    .await?
                    {
                        Attempted::Ok(v) => {
                            let warning = (!v.is_whole).then(|| warning_of_part(COSMOS_ROLES_API));
                            Ok(AzureDetailUpdate::CosmosRoles(idx, Some(v), warning))
                        }
                        Attempted::Failed { budget_spent } => Ok(AzureDetailUpdate::CosmosRoles(
                            idx,
                            None,
                            Some(detail_warning_for(COSMOS_ROLES_API, budget_spent)),
                        )),
                    }
                }
                AzureDetailSpec::SqlServerFirewall(indices, srv_id, srv_name) => {
                    match attempt(issues, SQL_FIREWALL_API, &srv_name, || {
                        read_firewall_open_to_all(arm, &srv_id, SQL_API_VERSION)
                    })
                    .await?
                    {
                        Attempted::Ok(v) => Ok(AzureDetailUpdate::SqlServerFirewall(indices, v)),
                        Attempted::Failed { .. } => {
                            Ok(AzureDetailUpdate::SqlServerFirewall(indices, None))
                        }
                    }
                }
                AzureDetailSpec::RoleAssignments(sub_id) => {
                    let place = format!("subscription {sub_id}");
                    match attempt(issues, ROLE_ASSIGNMENTS_API, &place, || {
                        read_role_assignments(arm, &sub_id)
                    })
                    .await?
                    {
                        Attempted::Ok(v) => Ok(AzureDetailUpdate::RoleAssignments(
                            sub_id.to_lowercase(),
                            Some(v),
                        )),
                        Attempted::Failed { .. } => Ok(AzureDetailUpdate::RoleAssignments(
                            sub_id.to_lowercase(),
                            None,
                        )),
                    }
                }
            }
        })
        .buffer_unordered(CONCURRENCY)
        .collect()
        .await
}

fn apply_azure_detail_updates(
    drafts: &mut [AzureStoreDraft],
    updates: Vec<Result<AzureDetailUpdate, CloudError>>,
) -> Result<HashMap<String, Option<Listed<AzureRoleAssignment>>>, CloudError> {
    let mut assignments_by_sub = HashMap::new();
    for res in updates {
        let update = res?;
        match update {
            AzureDetailUpdate::Containers(idx, val, warn) => {
                drafts[idx].containers = val;
                if let Some(w) = warn {
                    add_posture_warning(&mut drafts[idx].read.posture, w, None);
                }
            }
            AzureDetailUpdate::BlobService(idx, val, warn) => {
                if let Some((soft_delete, versioning)) = val {
                    set_fact(
                        &mut drafts[idx].read.posture,
                        "softDelete",
                        Some(soft_delete),
                    );
                    set_fact(
                        &mut drafts[idx].read.posture,
                        "versioning",
                        Some(versioning),
                    );
                }
                if let Some(w) = warn {
                    add_posture_warning(&mut drafts[idx].read.posture, w, None);
                }
            }
            AzureDetailUpdate::SqlEncryption(idx, val, warn) => {
                if let Some(enc) = val {
                    set_fact(&mut drafts[idx].read.posture, "encryptedAtRest", Some(enc));
                }
                if let Some(w) = warn {
                    add_posture_warning(&mut drafts[idx].read.posture, w, None);
                }
            }
            AzureDetailUpdate::FlexFirewall(idx, val, warn) => {
                if let Some(open) = val {
                    set_fact(
                        &mut drafts[idx].read.posture,
                        "openToAllAddresses",
                        Some(open),
                    );
                }
                if let Some(w) = warn {
                    add_posture_warning(&mut drafts[idx].read.posture, w, None);
                }
            }
            AzureDetailUpdate::CosmosRoles(idx, val, warn) => {
                drafts[idx].cosmos_roles = val;
                if let Some(w) = warn {
                    add_posture_warning(&mut drafts[idx].read.posture, w, None);
                }
            }
            AzureDetailUpdate::SqlServerFirewall(indices, val) => {
                for idx in indices {
                    if let Some(open) = val {
                        set_fact(
                            &mut drafts[idx].read.posture,
                            "openToAllAddresses",
                            Some(open),
                        );
                    } else {
                        add_posture_warning(
                            &mut drafts[idx].read.posture,
                            format!("Could not read its {}.", SQL_FIREWALL_API.what),
                            None,
                        );
                    }
                }
            }
            AzureDetailUpdate::RoleAssignments(sub_key, val) => {
                assignments_by_sub.insert(sub_key, val);
            }
        }
    }
    Ok(assignments_by_sub)
}

pub(super) fn configured_subscription_ids(settings: &ConnectionSettings) -> Vec<String> {
    let mut ids = Vec::new();
    match settings.config.get("subscriptionIds") {
        Some(Value::Array(arr)) => {
            for v in arr {
                let s = text_at(Some(v));
                if !s.is_empty() {
                    ids.push(s);
                }
            }
        }
        Some(Value::String(s)) => {
            for part in s.split(|c: char| c == ',' || c.is_whitespace()) {
                let t = part.trim();
                if !t.is_empty() {
                    ids.push(t.to_string());
                }
            }
        }
        _ => {}
    }
    if ids.is_empty() {
        let single = settings.config_text("subscriptionId");
        if !single.is_empty() {
            ids.push(single);
        }
    }
    unique_in_order(ids)
}

/// Reads every data store of an Azure connection's subscriptions for Data Security
/// (`readAzureDataSecurity`).
pub async fn read_azure_data_security(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    options: AzureDataSecurityReadOptions<'_>,
) -> Result<CloudDataSecurityReadResult, CloudError> {
    read_stores(clouds, settings, options)
        .await
        .map_err(explain_expired_secret)
}

pub(super) async fn read_stores(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    options: AzureDataSecurityReadOptions<'_>,
) -> Result<CloudDataSecurityReadResult, CloudError> {
    let tenant_id = settings.config_text("tenantId");
    let client_id = settings.config_text("clientId");
    let client_secret = settings.secret_text("clientSecret");
    if !is_tenant(&tenant_id) {
        return Err(CloudError::settings("Directory (tenant) ID is required."));
    }
    if !is_guid(&client_id) {
        return Err(CloudError::settings(
            "Application (client) ID must be a GUID.",
        ));
    }
    if client_secret.is_empty() {
        return Err(CloudError::settings("Client secret is required."));
    }

    let default_budget = ReadBudget::new(
        DEFAULT_MAX_REQUESTS,
        Duration::from_secs(DEFAULT_MAX_DURATION_SECS),
    );
    let budget = options.budget.unwrap_or(&default_budget);

    let us_gov = settings.is_azure_government()?;
    let management = clouds.endpoints.azure_management(us_gov);
    let token = sign_in(clouds, settings, us_gov).await?;
    let arm = ArmClient {
        clouds,
        management,
        token,
        secret: client_secret,
        budget,
    };

    let read_at = options.now.to_rfc3339_opts(SecondsFormat::Millis, true);
    let issues = AzureReadIssues::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut complete = true;

    // Resource Graph leaves out what the app may not read without a word, so the subscriptions
    // that the connection names are looked up in Azure's list of what the app can read.
    let named = configured_subscription_ids(settings);
    let listed = attempt(&issues, SUBSCRIPTIONS_API, "the tenant", || async {
        if !arm.budget.take() {
            return Err(CallErr::BudgetSpent);
        }
        list_azure_subscriptions(arm.clouds, &arm.management, &arm.token, &arm.secret)
            .await
            .map_err(CallErr::Cloud)
    })
    .await?;
    let mut subscription_ids = match listed {
        Attempted::Ok(listed) if named.is_empty() => listed
            .into_iter()
            .filter(|(_, _, state)| is_in_use(state))
            .map(|(id, _, _)| id)
            .collect(),
        Attempted::Ok(listed) => {
            let (readable, not_read) = part_by_access(&named, &listed);
            if let Some(warning) = not_read_warning(&not_read) {
                warnings.push(warning);
                complete = false;
            }
            readable
        }
        Attempted::Failed { .. } => {
            complete = false;
            named.clone()
        }
    };

    if subscription_ids.len() > CLOUD_MAX_ORGANIZATION_ACCOUNTS {
        warnings.push(format!(
            "The app may read {} subscriptions: the data stores of the first {CLOUD_MAX_ORGANIZATION_ACCOUNTS} are read. Name the ones to read under Subscriptions.",
            subscription_ids.len()
        ));
        subscription_ids.truncate(CLOUD_MAX_ORGANIZATION_ACCOUNTS);
        complete = false;
    }

    if subscription_ids.is_empty() {
        if complete {
            warnings.push(
                "The app may read no subscription. Give it the Monitoring Reader role on the subscriptions to read."
                    .to_string(),
            );
        }
        warnings.extend(issues.get_warnings().await);
        return Ok(CloudDataSecurityReadResult {
            stores: Vec::new(),
            warnings,
            complete: false,
        });
    }

    let place = if subscription_ids.len() == 1 {
        format!("subscription {}", subscription_ids[0])
    } else {
        format!("{} subscriptions", subscription_ids.len())
    };
    let listing = attempt(&issues, RESOURCE_GRAPH_API, &place, || async {
        if !arm.budget.take() {
            return Err(CallErr::BudgetSpent);
        }
        query_azure_resource_graph(
            arm.clouds,
            &arm.management,
            &arm.token,
            &arm.secret,
            &subscription_ids,
            AZURE_DATA_SECURITY_QUERY,
        )
        .await
        .map_err(CallErr::Cloud)
    })
    .await?;

    let (rows, rg_complete) = match listing {
        Attempted::Ok(v) => v,
        Attempted::Failed { .. } => {
            warnings.extend(issues.get_warnings().await);
            if issues.is_budget_spent().await {
                warnings.push(
                    "This read reached its limit before it listed the data stores.".to_string(),
                );
            }
            return Ok(CloudDataSecurityReadResult {
                stores: Vec::new(),
                warnings,
                complete: false,
            });
        }
    };

    if !rg_complete {
        complete = false;
        warnings.push(
            "The subscriptions have more data stores than one read lists: the rest are read next time."
                .to_string(),
        );
    }

    let mut drafts = build_drafts(&rows, &read_at);
    if drafts.len() > AZURE_MAX_DETAILED_STORES {
        complete = false;
        warnings.push(format!(
            "The subscriptions have {} data stores: the containers, firewall rules and encryption of the first {AZURE_MAX_DETAILED_STORES} are read.",
            drafts.len()
        ));
        for draft in drafts.iter_mut().skip(AZURE_MAX_DETAILED_STORES) {
            add_posture_warning(
                &mut draft.read.posture,
                "Some of its settings were not read: the connection has more stores than one read details."
                    .to_string(),
                None,
            );
        }
    }

    let detail_count = drafts.len().min(AZURE_MAX_DETAILED_STORES);
    let specs = build_azure_detail_specs(&drafts, detail_count, &subscription_ids);
    let updates = run_azure_detail_specs(&arm, &issues, specs).await;
    let assignments_by_sub = apply_azure_detail_updates(&mut drafts, updates)?;

    let mut principal_types: HashMap<String, String> = HashMap::new();
    for listed in assignments_by_sub.values().flatten() {
        for a in &listed.items {
            if !a.principal_type.is_empty() {
                principal_types.insert(a.principal_id.to_lowercase(), a.principal_type.clone());
            }
        }
    }
    let ours: HashSet<String> = options
        .connected_subscription_ids
        .into_iter()
        .chain(named)
        .chain(subscription_ids)
        .map(|s| s.trim().to_lowercase())
        .collect();

    for draft in &mut drafts {
        compose_store(draft, &assignments_by_sub, &principal_types, &ours);
    }

    if issues.is_budget_spent().await {
        complete = false;
        warnings.push(
            "This read reached its limit: the settings it did not get to are read next time."
                .to_string(),
        );
    }
    warnings.extend(issues.get_warnings().await);

    Ok(CloudDataSecurityReadResult {
        stores: drafts.into_iter().map(|d| d.read).collect(),
        warnings,
        complete,
    })
}
