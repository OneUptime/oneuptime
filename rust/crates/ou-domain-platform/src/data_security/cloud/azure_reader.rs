//! Microsoft Azure configuration and RBAC access reader for Data Security (Node's
//! `Server/Utils/DataSecurity/Cloud/Azure/AzureDataSecurityReader.ts` at `9d77202ce4e`).

use super::super::access::{level, AccessEntry};
use super::super::discovery::CloudStoreRead;
use super::super::kinds::kind;
use super::{
    add_posture_warning, normalize_cloud_tags, principal_type, set_fact, set_string_list,
    unique_in_order, CloudDataSecurityReadResult, DEFAULT_MAX_DURATION_SECS, DEFAULT_MAX_REQUESTS,
};
use chrono::{DateTime, SecondsFormat, Utc};
use futures::stream::{self, StreamExt};
use ou_domain_core::cloud_costs::records::{ReadBudget, CLOUD_MAX_ORGANIZATION_ACCOUNTS};
use ou_domain_core::cloud_savings::azure::{
    explain_expired_secret, is_guid, is_resource_id, is_tenant, list_azure_subscriptions,
    query_azure_resource_graph, send_azure_json, sign_in,
};
use ou_domain_core::cloud_savings::cloud::{
    CloudError, ConnectionSettings, FailureKind, URI_COMPONENT,
};
use ou_domain_core::cloud_savings::clouds::Clouds;
use percent_encoding::utf8_percent_encode;
use reqwest::Method;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use tokio::sync::Mutex;

const CONCURRENCY: usize = 8;

const STORAGE_TYPE: &str = "microsoft.storage/storageaccounts";
const SQL_SERVER_TYPE: &str = "microsoft.sql/servers";
const SQL_DATABASE_TYPE: &str = "microsoft.sql/servers/databases";
const COSMOS_TYPE: &str = "microsoft.documentdb/databaseaccounts";
const POSTGRES_TYPE: &str = "microsoft.dbforpostgresql/flexibleservers";
const MYSQL_TYPE: &str = "microsoft.dbformysql/flexibleservers";

const STORAGE_API_VERSION: &str = "2023-05-01";
const SQL_API_VERSION: &str = "2021-11-01";
const POSTGRES_API_VERSION: &str = "2022-12-01";
const MYSQL_API_VERSION: &str = "2022-01-01";
const COSMOS_API_VERSION: &str = "2024-05-15";
const ROLE_ASSIGNMENTS_API_VERSION: &str = "2022-04-01";

/// Most stores per read whose per-store ARM details are fetched (`AZURE_MAX_DETAILED_STORES`).
pub const AZURE_MAX_DETAILED_STORES: usize = 1000;
const MAX_ACCESS_ENTRIES: usize = 500;
const MAX_NAMED_CONTAINERS: usize = 10;
const MAX_PUBLIC_CONTAINER_ENTRIES: usize = 20;
const MAX_WARNING_PLACES: usize = 5;
const LIST_MAX_PAGES: usize = 20;

const GEO_REDUNDANT_SKUS: &[&str] = &[
    "standard_grs",
    "standard_ragrs",
    "standard_gzrs",
    "standard_ragzrs",
];

const COSMOS_NON_SQL_CAPABILITIES: &[&str] = &[
    "enablecassandra",
    "enablegremlin",
    "enablemongo",
    "enabletable",
];

/// The Resource Graph KQL query projecting every Data Security posture field (`AZURE_DATA_SECURITY_QUERY`).
pub const AZURE_DATA_SECURITY_QUERY: &str = "\
Resources
| where type in~ ('microsoft.storage/storageaccounts', 'microsoft.sql/servers', 'microsoft.sql/servers/databases', 'microsoft.documentdb/databaseaccounts', 'microsoft.dbforpostgresql/flexibleservers', 'microsoft.dbformysql/flexibleservers')
| where not(type =~ 'microsoft.sql/servers/databases' and name =~ 'master')
| project id, name, type, location, resourceGroup, subscriptionId, tenantId, tags, kind,
  skuName = tostring(sku.name),
  publicNetworkAccess = tostring(properties.publicNetworkAccess),
  serverPublicNetworkAccess = tostring(properties.network.publicNetworkAccess),
  allowBlobPublicAccess = properties.allowBlobPublicAccess,
  allowSharedKeyAccess = properties.allowSharedKeyAccess,
  supportsHttpsTrafficOnly = properties.supportsHttpsTrafficOnly,
  minimumTlsVersion = tostring(properties.minimumTlsVersion),
  minimalTlsVersion = tostring(properties.minimalTlsVersion),
  networkAcls = properties.networkAcls,
  encryptionKeySource = tostring(properties.encryption.keySource),
  blobEncryptionEnabled = properties.encryption.services.blob.enabled,
  secondaryLocation = tostring(properties.secondaryLocation),
  privateEndpointConnections = properties.privateEndpointConnections,
  administratorLogin = tostring(properties.administratorLogin),
  administrators = properties.administrators,
  passwordAuth = tostring(properties.authConfig.passwordAuth),
  ipRules = properties.ipRules,
  isVirtualNetworkFilterEnabled = properties.isVirtualNetworkFilterEnabled,
  disableLocalAuth = properties.disableLocalAuth,
  capabilities = properties.capabilities,
  backupPolicy = properties.backupPolicy,
  locations = properties.locations,
  keyVaultKeyUri = tostring(properties.keyVaultKeyUri),
  backupRetentionDays = properties.backup.backupRetentionDays,
  dataEncryptionType = tostring(properties.dataEncryption.type)";

struct AzureDataRole {
    name: &'static str,
    level: &'static str,
    kind: &'static str,
    through_keys: bool,
}

fn azure_data_role(role_id: &str) -> Option<AzureDataRole> {
    let r = |name, lvl, k, through_keys| {
        Some(AzureDataRole {
            name,
            level: lvl,
            kind: k,
            through_keys,
        })
    };
    match role_id {
        "2a2b9908-6ea1-4ae2-8e65-a410df84e7d1" => r(
            "Storage Blob Data Reader",
            level::READ,
            kind::AZURE_STORAGE_ACCOUNT,
            false,
        ),
        "ba92f5b4-2d11-453d-a403-e96b0029c9fe" => r(
            "Storage Blob Data Contributor",
            level::WRITE,
            kind::AZURE_STORAGE_ACCOUNT,
            false,
        ),
        "b7e6dc6d-f1e8-4753-8033-0f276bb0955b" => r(
            "Storage Blob Data Owner",
            level::ADMIN,
            kind::AZURE_STORAGE_ACCOUNT,
            false,
        ),
        "19e7f393-937e-4f77-808e-94535e297925" => r(
            "Storage Queue Data Reader",
            level::READ,
            kind::AZURE_STORAGE_ACCOUNT,
            false,
        ),
        "974c5e8b-45b9-4653-ba55-5f855dd0fb88" => r(
            "Storage Queue Data Contributor",
            level::WRITE,
            kind::AZURE_STORAGE_ACCOUNT,
            false,
        ),
        "76199698-9eea-4c19-bc75-cec21354c6b6" => r(
            "Storage Table Data Reader",
            level::READ,
            kind::AZURE_STORAGE_ACCOUNT,
            false,
        ),
        "0a9a7e1f-b9d0-4cc4-a60d-0319b160aaa3" => r(
            "Storage Table Data Contributor",
            level::WRITE,
            kind::AZURE_STORAGE_ACCOUNT,
            false,
        ),
        "aba4ae5f-2193-4029-9191-0cb91df5e314" => r(
            "Storage File Data SMB Share Reader",
            level::READ,
            kind::AZURE_STORAGE_ACCOUNT,
            false,
        ),
        "0c867c2a-1d8c-454a-a3db-ab2ea1bdc8bb" => r(
            "Storage File Data SMB Share Contributor",
            level::WRITE,
            kind::AZURE_STORAGE_ACCOUNT,
            false,
        ),
        "a7264617-510b-434b-a828-9731dc254ea7" => r(
            "Storage File Data SMB Share Elevated Contributor",
            level::ADMIN,
            kind::AZURE_STORAGE_ACCOUNT,
            false,
        ),
        "c12c1c16-33a1-487b-954d-41c89c60f349" => r(
            "Reader and Data Access",
            level::WRITE,
            kind::AZURE_STORAGE_ACCOUNT,
            true,
        ),
        "81a9662b-bebf-436f-a333-f67b29880f12" => r(
            "Storage Account Key Operator Service Role",
            level::WRITE,
            kind::AZURE_STORAGE_ACCOUNT,
            true,
        ),
        "17d1049b-9a84-46fb-8f53-869881c3d3ab" => r(
            "Storage Account Contributor",
            level::WRITE,
            kind::AZURE_STORAGE_ACCOUNT,
            true,
        ),
        "5bd9cd88-fe45-4216-938b-f97437e15450" => r(
            "DocumentDB Account Contributor",
            level::WRITE,
            kind::AZURE_COSMOSDB_ACCOUNT,
            true,
        ),
        "fbdf93bf-df7d-467e-a4d2-9458aa1360c8" => r(
            "Cosmos DB Account Reader Role",
            level::READ,
            kind::AZURE_COSMOSDB_ACCOUNT,
            true,
        ),
        _ => None,
    }
}

fn cosmos_data_role(role_id: &str) -> Option<(&'static str, &'static str)> {
    match role_id {
        "00000000-0000-0000-0000-000000000001" => {
            Some(("Cosmos DB Built-in Data Reader", level::READ))
        }
        "00000000-0000-0000-0000-000000000002" => {
            Some(("Cosmos DB Built-in Data Contributor", level::WRITE))
        }
        _ => None,
    }
}

#[derive(Clone, Copy)]
struct AzureReadApi {
    key: &'static str,
    what: &'static str,
    permission: &'static str,
}

const SUBSCRIPTIONS_API: AzureReadApi = AzureReadApi {
    key: "subscriptions",
    what: "subscriptions",
    permission: "Microsoft.Resources/subscriptions/read",
};
const RESOURCE_GRAPH_API: AzureReadApi = AzureReadApi {
    key: "resource-graph",
    what: "data stores",
    permission: "Microsoft.ResourceGraph/resources/read",
};
const CONTAINERS_API: AzureReadApi = AzureReadApi {
    key: "containers",
    what: "blob containers",
    permission: "Microsoft.Storage/storageAccounts/blobServices/containers/read",
};
const BLOB_SERVICE_API: AzureReadApi = AzureReadApi {
    key: "blob-service",
    what: "blob soft delete and versioning",
    permission: "Microsoft.Storage/storageAccounts/blobServices/read",
};
const SQL_FIREWALL_API: AzureReadApi = AzureReadApi {
    key: "sql-firewall",
    what: "SQL server firewall rules",
    permission: "Microsoft.Sql/servers/firewallRules/read",
};
const SQL_ENCRYPTION_API: AzureReadApi = AzureReadApi {
    key: "sql-encryption",
    what: "transparent data encryption",
    permission: "Microsoft.Sql/servers/databases/transparentDataEncryption/read",
};
const POSTGRES_FIREWALL_API: AzureReadApi = AzureReadApi {
    key: "postgres-firewall",
    what: "PostgreSQL firewall rules",
    permission: "Microsoft.DBforPostgreSQL/flexibleServers/firewallRules/read",
};
const MYSQL_FIREWALL_API: AzureReadApi = AzureReadApi {
    key: "mysql-firewall",
    what: "MySQL firewall rules",
    permission: "Microsoft.DBforMySQL/flexibleServers/firewallRules/read",
};
const COSMOS_ROLES_API: AzureReadApi = AzureReadApi {
    key: "cosmos-roles",
    what: "Cosmos DB data role assignments",
    permission: "Microsoft.DocumentDB/databaseAccounts/sqlRoleAssignments/read",
};
const ROLE_ASSIGNMENTS_API: AzureReadApi = AzureReadApi {
    key: "role-assignments",
    what: "role assignments",
    permission: "Microsoft.Authorization/roleAssignments/read",
};

/// Options controlling one Azure Data Security configuration read.
#[derive(Debug)]
pub struct AzureDataSecurityReadOptions<'a> {
    /// Connected Azure subscription IDs for this OneUptime project.
    pub connected_subscription_ids: Vec<String>,
    /// Clock timestamp for `readAt`.
    pub now: DateTime<Utc>,
    /// Shared request/time budget (also tracks `requestsMade`).
    pub budget: Option<&'a ReadBudget>,
}

#[derive(Debug, Clone)]
struct AzureContainer {
    name: String,
    public_access: String,
}

#[derive(Debug, Clone)]
struct AzureRoleAssignment {
    role_id: String,
    principal_id: String,
    principal_type: String,
    scope: String,
    scope_key: String,
}

#[derive(Debug, Clone)]
struct AzureCosmosRoleAssignment {
    role_id: String,
    principal_id: String,
    scope: String,
}

struct AzureStoreDraft {
    resource_type: String,
    row: Map<String, Value>,
    arm_id: String,
    id_key: String,
    subscription_id: String,
    read: CloudStoreRead,
    server: Option<Map<String, Value>>,
    server_key: Option<String>,
    containers: Option<Option<Vec<AzureContainer>>>,
    cosmos_roles: Option<Option<Vec<AzureCosmosRoleAssignment>>>,
}

#[derive(Debug)]
enum CallErr {
    Cloud(CloudError),
    BudgetSpent,
}

enum Attempted<T> {
    Ok(T),
    Failed { budget_spent: bool },
}

fn text_at(val: Option<&Value>) -> String {
    val.and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn flag_at(val: Option<&Value>) -> Option<bool> {
    match val {
        Some(Value::Bool(b)) => Some(*b),
        Some(Value::String(s)) if s == "true" || s == "True" => Some(true),
        Some(Value::String(s)) if s == "false" || s == "False" => Some(false),
        _ => None,
    }
}

fn number_or_null(val: Option<&Value>) -> Option<f64> {
    match val {
        Some(Value::Number(n)) => n.as_f64().filter(|v| v.is_finite()),
        Some(Value::String(s)) if !s.trim().is_empty() => {
            s.trim().parse::<f64>().ok().filter(|v| v.is_finite())
        }
        _ => None,
    }
}

fn last_segment(id: &str) -> String {
    id.split('/')
        .rfind(|p| !p.is_empty())
        .unwrap_or("")
        .to_string()
}

fn subscription_of(id: &str) -> String {
    let parts: Vec<&str> = id.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() >= 2 && parts[0].eq_ignore_ascii_case("subscriptions") {
        parts[1].to_string()
    } else {
        String::new()
    }
}

/// Normalizes Azure TLS strings (`"TLS1_2"`, `"Tls12"`, `"1.2"`, `"Tls"` -> `"1.0"`).
pub fn normalize_azure_tls_version(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.eq_ignore_ascii_case("tls") {
        return "1.0".to_string();
    }
    let bytes = trimmed.as_bytes();
    for i in 0..bytes.len() {
        if !bytes[i].is_ascii_digit() {
            continue;
        }
        if i + 2 < bytes.len()
            && (bytes[i + 1] == b'.' || bytes[i + 1] == b'_')
            && bytes[i + 2].is_ascii_digit()
        {
            return format!("{}.{}", bytes[i] as char, bytes[i + 2] as char);
        }
        if i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() {
            return format!("{}.{}", bytes[i] as char, bytes[i + 1] as char);
        }
    }
    trimmed.to_string()
}

fn normalize_location(value: &str) -> String {
    value.to_lowercase().split(' ').collect::<String>()
}

fn is_all_addresses_range(start: &str, end: &str) -> bool {
    start.trim() == "0.0.0.0" && end.trim() == "255.255.255.255"
}

fn is_all_addresses_cidr(value: &str) -> bool {
    matches!(value.trim(), "0.0.0.0/0" | "::/0")
}

fn public_access_setting(value: &str) -> Option<bool> {
    match value.to_lowercase().as_str() {
        "enabled" => Some(true),
        "disabled" | "securedbyperimeter" => Some(false),
        _ => None,
    }
}

fn describe_places(places: &[String]) -> String {
    let named = places
        .iter()
        .take(MAX_WARNING_PLACES)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    let more = places.len().saturating_sub(MAX_WARNING_PLACES);
    if more > 0 {
        format!("{named} and {more} more")
    } else {
        named
    }
}

struct IssueRecord {
    api: AzureReadApi,
    places: Vec<String>,
    refused: bool,
    reason: String,
}

#[derive(Default)]
struct IssuesInner {
    order: Vec<&'static str>,
    by_api: HashMap<&'static str, IssueRecord>,
    budget_spent: bool,
}

struct AzureReadIssues {
    inner: Mutex<IssuesInner>,
}

impl AzureReadIssues {
    fn new() -> Self {
        Self {
            inner: Mutex::new(IssuesInner::default()),
        }
    }

    async fn mark_budget_spent(&self) {
        self.inner.lock().await.budget_spent = true;
    }

    async fn is_budget_spent(&self) -> bool {
        self.inner.lock().await.budget_spent
    }

    async fn record(&self, api: AzureReadApi, place: &str, err: &CloudError) {
        let mut guard = self.inner.lock().await;
        if let Some(existing) = guard.by_api.get_mut(api.key) {
            if !existing.places.iter().any(|p| p == place) {
                existing.places.push(place.to_string());
            }
            return;
        }
        guard.order.push(api.key);
        guard.by_api.insert(
            api.key,
            IssueRecord {
                api,
                places: vec![place.to_string()],
                refused: err.kind == FailureKind::Permission,
                reason: err.message.clone(),
            },
        );
    }

    async fn get_warnings(&self) -> Vec<String> {
        let guard = self.inner.lock().await;
        let mut out = Vec::new();
        for key in &guard.order {
            if let Some(entry) = guard.by_api.get(key) {
                let places = describe_places(&entry.places);
                if entry.refused {
                    out.push(format!(
                        "The app may not read the {} of {places}: give it a role with {}.",
                        entry.api.what, entry.api.permission
                    ));
                } else {
                    out.push(format!(
                        "Could not read the {} of {places}: {}",
                        entry.api.what, entry.reason
                    ));
                }
            }
        }
        out
    }
}

async fn attempt<T, F, Fut>(
    issues: &AzureReadIssues,
    api: AzureReadApi,
    place: &str,
    call: F,
) -> Result<Attempted<T>, CloudError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<T, CallErr>>,
{
    match call().await {
        Ok(val) => Ok(Attempted::Ok(val)),
        Err(CallErr::BudgetSpent) => {
            issues.mark_budget_spent().await;
            Ok(Attempted::Failed { budget_spent: true })
        }
        Err(CallErr::Cloud(err)) => {
            if err.kind == FailureKind::Authentication {
                return Err(err);
            }
            issues.record(api, place, &err).await;
            Ok(Attempted::Failed {
                budget_spent: false,
            })
        }
    }
}

struct ArmClient<'a> {
    clouds: &'a Clouds,
    management: String,
    token: String,
    secret: String,
    budget: &'a ReadBudget,
}

impl<'a> ArmClient<'a> {
    fn management_url(&self, id: &str, path: &str, api_version: &str) -> Result<String, CallErr> {
        if !is_resource_id(id) {
            return Err(CallErr::Cloud(CloudError::settings(
                "Resource ID is not a valid Azure Resource Manager resource ID.",
            )));
        }
        Ok(format!(
            "{}{id}{path}?api-version={api_version}",
            self.management
        ))
    }

    async fn get_json(&self, url: &str, step: &str) -> Result<Value, CallErr> {
        if !self.budget.take() {
            return Err(CallErr::BudgetSpent);
        }
        send_azure_json(
            self.clouds,
            &self.token,
            &self.secret,
            Method::GET,
            url,
            None,
            step,
            true,
        )
        .await
        .map_err(CallErr::Cloud)
    }

    async fn list_all(
        &self,
        first_url: String,
        step: &str,
    ) -> Result<(Vec<Map<String, Value>>, bool), CallErr> {
        let host_of = |raw: &str| {
            reqwest::Url::parse(raw).ok().and_then(|u| {
                u.host_str()
                    .map(|h| (h.to_string(), u.port_or_known_default()))
            })
        };
        let expected_host = host_of(&self.management);
        let mut items = Vec::new();
        let mut url = first_url;
        for _ in 0..LIST_MAX_PAGES {
            let body = self.get_json(&url, step).await?;
            if let Some(arr) = body.get("value").and_then(Value::as_array) {
                for item in arr {
                    if let Some(obj) = item.as_object() {
                        items.push(obj.clone());
                    }
                }
            }
            let next = text_at(body.get("nextLink"));
            if next.is_empty() || next == url || host_of(&next) != expected_host {
                return Ok((items, true));
            }
            url = next;
        }
        Ok((items, false))
    }
}

fn new_store(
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
        tags: normalize_cloud_tags(row.get("tags")),
        posture,
        access: Vec::new(),
        size_in_bytes: None,
        object_count: None,
        last_activity_at: None,
    }
}

fn is_file_storage(row: &Map<String, Value>) -> bool {
    text_at(row.get("kind")).eq_ignore_ascii_case("filestorage")
}

fn storage_network(row: &Map<String, Value>) -> (bool, bool) {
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

fn storage_posture(row: &Map<String, Value>, read_at: &str) -> Map<String, Value> {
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
    let repl = if GEO_REDUNDANT_SKUS.contains(&sku.as_str()) && !secondary.is_empty() {
        vec![secondary]
    } else {
        Vec::new()
    };
    set_string_list(&mut posture, "replicationRegions", Some(repl));
    if !file_storage {
        set_fact(&mut posture, "softDelete", None);
        set_fact(&mut posture, "versioning", None);
    }
    posture
}

fn sql_database_posture(server: Option<&Map<String, Value>>, read_at: &str) -> Map<String, Value> {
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

fn cosmos_backup_retention_days(policy: Option<&Map<String, Value>>) -> Option<f64> {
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

fn cosmos_posture(row: &Map<String, Value>, read_at: &str) -> Map<String, Value> {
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
    if let Some(days) = retention {
        if days.fract() == 0.0 && days.abs() < 1e15 {
            posture.insert("backupRetentionDays".to_string(), json!(days as i64));
        } else {
            posture.insert("backupRetentionDays".to_string(), json!(days));
        }
    }
    if !tls.is_empty() {
        posture.insert(
            "minimumTlsVersion".to_string(),
            Value::String(normalize_azure_tls_version(&tls)),
        );
    }
    posture
}

fn flexible_server_posture(row: &Map<String, Value>, read_at: &str) -> Map<String, Value> {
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

fn build_drafts(rows: &[Value], read_at: &str) -> Vec<AzureStoreDraft> {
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
                let Some(server_idx) = id_key.rfind("/databases/") else {
                    continue;
                };
                if db_name.eq_ignore_ascii_case("master") {
                    continue;
                }
                let server_key = id_key[..server_idx].to_string();
                let server = servers.get(&server_key).cloned();
                let full_name = format!("{}/{db_name}", last_segment(&arm_id[..server_idx]));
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

fn has_cosmos_data_roles(row: &Map<String, Value>) -> bool {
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

async fn read_containers(
    arm: &ArmClient<'_>,
    account_id: &str,
) -> Result<Vec<AzureContainer>, CallErr> {
    let url = arm.management_url(
        account_id,
        "/blobServices/default/containers",
        STORAGE_API_VERSION,
    )?;
    let (items, _) = arm.list_all(url, "blob containers request").await?;
    Ok(items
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
        .collect())
}

async fn read_blob_service(arm: &ArmClient<'_>, account_id: &str) -> Result<(bool, bool), CallErr> {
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

async fn read_firewall_open_to_all(
    arm: &ArmClient<'_>,
    server_id: &str,
    api_version: &str,
) -> Result<bool, CallErr> {
    let url = arm.management_url(server_id, "/firewallRules", api_version)?;
    let (items, _) = arm.list_all(url, "firewall rules request").await?;
    Ok(items.iter().any(|rule| {
        let props = rule.get("properties").and_then(Value::as_object);
        let start = props
            .map(|p| text_at(p.get("startIpAddress")))
            .unwrap_or_default();
        let end = props
            .map(|p| text_at(p.get("endIpAddress")))
            .unwrap_or_default();
        is_all_addresses_range(&start, &end)
    }))
}

async fn read_transparent_data_encryption(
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

async fn read_cosmos_role_assignments(
    arm: &ArmClient<'_>,
    account_id: &str,
) -> Result<Vec<AzureCosmosRoleAssignment>, CallErr> {
    let url = arm.management_url(account_id, "/sqlRoleAssignments", COSMOS_API_VERSION)?;
    let (items, _) = arm
        .list_all(url, "Cosmos DB role assignments request")
        .await?;
    Ok(items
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
        .collect())
}

fn scope_key_of(scope: &str) -> String {
    let mut trimmed = scope;
    while trimmed.len() > 1 && trimmed.ends_with('/') {
        trimmed = &trimmed[..trimmed.len() - 1];
    }
    trimmed.to_lowercase()
}

async fn read_role_assignments(
    arm: &ArmClient<'_>,
    subscription_id: &str,
) -> Result<Vec<AzureRoleAssignment>, CallErr> {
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
    let (items, _) = arm.list_all(url, "role assignments request").await?;
    let mut out = Vec::new();
    for item in items {
        let Some(props) = item.get("properties").and_then(Value::as_object) else {
            continue;
        };
        let role_id = last_segment(&text_at(props.get("roleDefinitionId"))).to_lowercase();
        let principal_id = text_at(props.get("principalId"));
        let scope = text_at(props.get("scope"));
        if !role_id.is_empty() && !principal_id.is_empty() && !scope.is_empty() {
            let scope_key = scope_key_of(&scope);
            out.push(AzureRoleAssignment {
                role_id,
                principal_id,
                principal_type: text_at(props.get("principalType")),
                scope,
                scope_key,
            });
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScopeRelation {
    At,
    Above,
    Below,
}

fn scope_relation(store_key: &str, scope_key: &str) -> Option<ScopeRelation> {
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

fn describe_scope(scope: &str) -> String {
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

fn principal_type_of(value: &str) -> &'static str {
    match value.to_lowercase().as_str() {
        "user" => principal_type::USER,
        "group" | "foreigngroup" => principal_type::GROUP,
        _ => principal_type::SERVICE_PRINCIPAL,
    }
}

fn entra_principal_type(value: &str) -> &'static str {
    match value.to_lowercase().as_str() {
        "group" => principal_type::GROUP,
        "application" => principal_type::SERVICE_PRINCIPAL,
        _ => principal_type::USER,
    }
}

fn is_public_container_access(value: &str) -> bool {
    matches!(value.to_lowercase().as_str(), "blob" | "container")
}

fn keep_entries(entries: Vec<AccessEntry>) -> Vec<AccessEntry> {
    let mut seen = HashSet::new();
    let mut kept = Vec::new();
    for entry in entries {
        if seen.insert(entry.key()) {
            kept.push(entry);
            if kept.len() >= MAX_ACCESS_ENTRIES {
                break;
            }
        }
    }
    kept
}

fn compose_store(
    draft: &mut AzureStoreDraft,
    assignments_by_sub: &HashMap<String, Option<Vec<AzureRoleAssignment>>>,
    principal_types: &HashMap<String, String>,
    ours: &HashSet<String>,
) {
    let mut entries: Vec<AccessEntry> = Vec::new();
    let mut external: Vec<String> = Vec::new();

    // External private endpoints and resource access rules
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

    if draft.resource_type == STORAGE_TYPE {
        let blocked = draft
            .read
            .posture
            .get("blockPublicAccess")
            .and_then(Value::as_bool)
            == Some(true);
        if is_file_storage(&draft.row) || blocked {
            set_fact(&mut draft.read.posture, "publicRead", Some(false));
        } else if let Some(Some(ref containers)) = draft.containers {
            let open: Vec<&AzureContainer> = containers
                .iter()
                .filter(|c| is_public_container_access(&c.public_access))
                .collect();
            set_fact(
                &mut draft.read.posture,
                "publicRead",
                Some(!open.is_empty()),
            );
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
                            "Anonymous access: container {} ({})",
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
        }
    }

    if draft.resource_type == STORAGE_TYPE || draft.resource_type == COSMOS_TYPE {
        match assignments_by_sub.get(&draft.subscription_id.to_lowercase()) {
            Some(Some(assignments)) => {
                let keys_usable = draft
                    .read
                    .posture
                    .get("sharedKeyAccess")
                    .and_then(Value::as_bool)
                    != Some(false);
                for a in assignments {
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
                            "Role assignment: {}{where_text}{}",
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
            Some(None) => {
                add_posture_warning(
                    &mut draft.read.posture,
                    format!("Could not read its {}.", ROLE_ASSIGNMENTS_API.what),
                    None,
                );
            }
            None => {}
        }
    }

    if draft.resource_type == COSMOS_TYPE {
        if let Some(Some(ref cosmos_roles)) = draft.cosmos_roles {
            for a in cosmos_roles {
                let known = cosmos_data_role(&a.role_id);
                let where_text = if a
                    .scope
                    .to_lowercase()
                    .starts_with(&format!("{}/", draft.id_key))
                {
                    format!(" (on {})", &a.scope[draft.id_key.len() + 1..])
                } else {
                    String::new()
                };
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
                        "Cosmos DB data role: {}{where_text}",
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
                    granted_via: format!("Microsoft Entra admin of server {server_name}"),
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
                    granted_via: format!("SQL administrator login of server {server_name}"),
                    is_external: false,
                    is_public: false,
                    last_used_at: None,
                    is_unused: false,
                });
            }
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

    draft.read.access = keep_entries(entries);
    set_string_list(
        &mut draft.read.posture,
        "sharedWithExternal",
        Some(unique_in_order(external)),
    );
}

fn configured_subscription_ids(settings: &ConnectionSettings) -> Vec<String> {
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

async fn read_stores(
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

    let us_gov = settings
        .config_text("cloud")
        .eq_ignore_ascii_case("us-government");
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

    let mut subscription_ids = configured_subscription_ids(settings);
    if subscription_ids.is_empty() {
        let listed = attempt(&issues, SUBSCRIPTIONS_API, "the tenant", || async {
            if !arm.budget.take() {
                return Err(CallErr::BudgetSpent);
            }
            list_azure_subscriptions(arm.clouds, &arm.management, &arm.token, &arm.secret)
                .await
                .map_err(CallErr::Cloud)
        })
        .await?;
        match listed {
            Attempted::Ok(subs) => {
                subscription_ids = subs
                    .into_iter()
                    .filter(|(_, _, state)| {
                        !state.eq_ignore_ascii_case("disabled")
                            && !state.eq_ignore_ascii_case("deleted")
                    })
                    .map(|(id, _, _)| id)
                    .collect();
            }
            Attempted::Failed { .. } => {
                complete = false;
            }
        }
    }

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

    // Per-store detail reads (up to AZURE_MAX_DETAILED_STORES), SQL server firewalls, and subscription RBAC.
    let detail_count = drafts.len().min(AZURE_MAX_DETAILED_STORES);

    enum DetailUpdate {
        Containers(usize, Option<Vec<AzureContainer>>, Option<String>),
        BlobService(usize, Option<(bool, bool)>, Option<String>),
        SqlEncryption(usize, Option<bool>, Option<String>),
        FlexFirewall(usize, Option<bool>, Option<String>),
        CosmosRoles(
            usize,
            Option<Vec<AzureCosmosRoleAssignment>>,
            Option<String>,
        ),
        SqlServerFirewall(Vec<usize>, Option<bool>),
        RoleAssignments(String, Option<Vec<AzureRoleAssignment>>),
    }

    enum TaskSpec {
        Containers(usize, String, String),
        BlobService(usize, String, String),
        SqlEncryption(usize, String, String),
        FlexFirewall(usize, String, String, AzureReadApi, &'static str),
        CosmosRoles(usize, String, String),
        SqlServerFirewall(Vec<usize>, String, String),
        RoleAssignments(String),
    }

    let mut specs: Vec<TaskSpec> = Vec::new();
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
                specs.push(TaskSpec::Containers(
                    idx,
                    draft.arm_id.clone(),
                    store_name.clone(),
                ));
            }
            specs.push(TaskSpec::BlobService(
                idx,
                draft.arm_id.clone(),
                store_name.clone(),
            ));
        }
        if draft.resource_type == SQL_DATABASE_TYPE {
            specs.push(TaskSpec::SqlEncryption(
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
            specs.push(TaskSpec::FlexFirewall(
                idx,
                draft.arm_id.clone(),
                store_name.clone(),
                api,
                ver,
            ));
        }
        if draft.resource_type == COSMOS_TYPE && has_cosmos_data_roles(&draft.row) {
            specs.push(TaskSpec::CosmosRoles(idx, draft.arm_id.clone(), store_name));
        }
    }
    for (_, (srv_id, srv_name, indices)) in sql_by_server {
        specs.push(TaskSpec::SqlServerFirewall(indices, srv_id, srv_name));
    }
    for sub_id in &subscription_ids {
        specs.push(TaskSpec::RoleAssignments(sub_id.clone()));
    }

    let warning_for = |api: AzureReadApi, budget_spent: bool| {
        if budget_spent {
            "Some of its settings were not read this time: the read reached its limit.".to_string()
        } else {
            format!("Could not read its {}.", api.what)
        }
    };

    let arm_ref = &arm;
    let issues_ref = &issues;
    let updates: Vec<Result<DetailUpdate, CloudError>> = stream::iter(specs)
        .map(|spec| async move {
            match spec {
                TaskSpec::Containers(idx, arm_id, name) => {
                    match attempt(issues_ref, CONTAINERS_API, &name, || {
                        read_containers(arm_ref, &arm_id)
                    })
                    .await?
                    {
                        Attempted::Ok(v) => Ok(DetailUpdate::Containers(idx, Some(v), None)),
                        Attempted::Failed { budget_spent } => Ok(DetailUpdate::Containers(
                            idx,
                            None,
                            Some(warning_for(CONTAINERS_API, budget_spent)),
                        )),
                    }
                }
                TaskSpec::BlobService(idx, arm_id, name) => {
                    match attempt(issues_ref, BLOB_SERVICE_API, &name, || {
                        read_blob_service(arm_ref, &arm_id)
                    })
                    .await?
                    {
                        Attempted::Ok(v) => Ok(DetailUpdate::BlobService(idx, Some(v), None)),
                        Attempted::Failed { budget_spent } => Ok(DetailUpdate::BlobService(
                            idx,
                            None,
                            Some(warning_for(BLOB_SERVICE_API, budget_spent)),
                        )),
                    }
                }
                TaskSpec::SqlEncryption(idx, arm_id, name) => {
                    match attempt(issues_ref, SQL_ENCRYPTION_API, &name, || {
                        read_transparent_data_encryption(arm_ref, &arm_id)
                    })
                    .await?
                    {
                        Attempted::Ok(v) => Ok(DetailUpdate::SqlEncryption(idx, Some(v), None)),
                        Attempted::Failed { budget_spent } => Ok(DetailUpdate::SqlEncryption(
                            idx,
                            None,
                            Some(warning_for(SQL_ENCRYPTION_API, budget_spent)),
                        )),
                    }
                }
                TaskSpec::FlexFirewall(idx, arm_id, name, api, ver) => {
                    match attempt(issues_ref, api, &name, || {
                        read_firewall_open_to_all(arm_ref, &arm_id, ver)
                    })
                    .await?
                    {
                        Attempted::Ok(v) => Ok(DetailUpdate::FlexFirewall(idx, Some(v), None)),
                        Attempted::Failed { budget_spent } => Ok(DetailUpdate::FlexFirewall(
                            idx,
                            None,
                            Some(warning_for(api, budget_spent)),
                        )),
                    }
                }
                TaskSpec::CosmosRoles(idx, arm_id, name) => {
                    match attempt(issues_ref, COSMOS_ROLES_API, &name, || {
                        read_cosmos_role_assignments(arm_ref, &arm_id)
                    })
                    .await?
                    {
                        Attempted::Ok(v) => Ok(DetailUpdate::CosmosRoles(idx, Some(v), None)),
                        Attempted::Failed { budget_spent } => Ok(DetailUpdate::CosmosRoles(
                            idx,
                            None,
                            Some(warning_for(COSMOS_ROLES_API, budget_spent)),
                        )),
                    }
                }
                TaskSpec::SqlServerFirewall(indices, srv_id, srv_name) => {
                    match attempt(issues_ref, SQL_FIREWALL_API, &srv_name, || {
                        read_firewall_open_to_all(arm_ref, &srv_id, SQL_API_VERSION)
                    })
                    .await?
                    {
                        Attempted::Ok(v) => Ok(DetailUpdate::SqlServerFirewall(indices, Some(v))),
                        Attempted::Failed { .. } => {
                            Ok(DetailUpdate::SqlServerFirewall(indices, None))
                        }
                    }
                }
                TaskSpec::RoleAssignments(sub_id) => {
                    let place = format!("subscription {sub_id}");
                    match attempt(issues_ref, ROLE_ASSIGNMENTS_API, &place, || {
                        read_role_assignments(arm_ref, &sub_id)
                    })
                    .await?
                    {
                        Attempted::Ok(v) => Ok(DetailUpdate::RoleAssignments(
                            sub_id.to_lowercase(),
                            Some(v),
                        )),
                        Attempted::Failed { .. } => {
                            Ok(DetailUpdate::RoleAssignments(sub_id.to_lowercase(), None))
                        }
                    }
                }
            }
        })
        .buffer_unordered(CONCURRENCY)
        .collect()
        .await;

    let mut assignments_by_sub: HashMap<String, Option<Vec<AzureRoleAssignment>>> = HashMap::new();
    for res in updates {
        let update = res?;
        match update {
            DetailUpdate::Containers(idx, val, warn) => {
                drafts[idx].containers = Some(val);
                if let Some(w) = warn {
                    add_posture_warning(&mut drafts[idx].read.posture, w, None);
                }
            }
            DetailUpdate::BlobService(idx, val, warn) => {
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
            DetailUpdate::SqlEncryption(idx, val, warn) => {
                if let Some(enc) = val {
                    set_fact(&mut drafts[idx].read.posture, "encryptedAtRest", Some(enc));
                }
                if let Some(w) = warn {
                    add_posture_warning(&mut drafts[idx].read.posture, w, None);
                }
            }
            DetailUpdate::FlexFirewall(idx, val, warn) => {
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
            DetailUpdate::CosmosRoles(idx, val, warn) => {
                drafts[idx].cosmos_roles = Some(val);
                if let Some(w) = warn {
                    add_posture_warning(&mut drafts[idx].read.posture, w, None);
                }
            }
            DetailUpdate::SqlServerFirewall(indices, val) => {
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
            DetailUpdate::RoleAssignments(sub_key, val) => {
                assignments_by_sub.insert(sub_key, val);
            }
        }
    }

    let mut principal_types: HashMap<String, String> = HashMap::new();
    for list in assignments_by_sub.values().flatten() {
        for a in list {
            if !a.principal_type.is_empty() {
                principal_types.insert(a.principal_id.to_lowercase(), a.principal_type.clone());
            }
        }
    }
    let ours: HashSet<String> = options
        .connected_subscription_ids
        .into_iter()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_azure_tls_versions() {
        assert_eq!(normalize_azure_tls_version("TLS1_2"), "1.2");
        assert_eq!(normalize_azure_tls_version("Tls12"), "1.2");
        assert_eq!(normalize_azure_tls_version("1.3"), "1.3");
        assert_eq!(normalize_azure_tls_version("Tls"), "1.0");
        assert_eq!(normalize_azure_tls_version("None"), "None");
    }

    #[test]
    fn computes_scope_relations_and_descriptions() {
        let store = "/subscriptions/sub-1/resourcegroups/rg-data/providers/microsoft.storage/storageaccounts/acct1";
        assert_eq!(
            scope_relation(store, "/subscriptions/sub-1"),
            Some(ScopeRelation::Above)
        );
        assert_eq!(
            scope_relation(
                store,
                &format!("{store}/blobservices/default/containers/exports")
            ),
            Some(ScopeRelation::Below)
        );
        assert_eq!(
            describe_scope("/subscriptions/sub-1/resourceGroups/rg-data"),
            "resource group rg-data"
        );
    }
}
