//! Microsoft Azure configuration and RBAC access reader for Data Security (Node's
//! `Server/Utils/DataSecurity/Cloud/Azure/AzureDataSecurityReader.ts` at `9d77202ce4e`).

mod compose;
mod posture;
#[cfg(test)]
mod tests;

pub use compose::read_azure_data_security;

use crate::data_security::access::level;
use crate::data_security::discovery::CloudStoreRead;
use crate::data_security::kinds::kind;
use chrono::{DateTime, Utc};
use ou_domain_core::cloud_costs::records::ReadBudget;
use ou_domain_core::cloud_savings::azure::{is_resource_id, send_azure_json};
use ou_domain_core::cloud_savings::cloud::{CloudError, FailureKind};
use ou_domain_core::cloud_savings::clouds::Clouds;
use reqwest::Method;
use serde_json::{Map, Value};
use std::collections::HashMap;
use tokio::sync::Mutex;

pub(super) const CONCURRENCY: usize = 8;

pub(super) const STORAGE_TYPE: &str = "microsoft.storage/storageaccounts";
pub(super) const SQL_SERVER_TYPE: &str = "microsoft.sql/servers";
pub(super) const SQL_DATABASE_TYPE: &str = "microsoft.sql/servers/databases";
pub(super) const COSMOS_TYPE: &str = "microsoft.documentdb/databaseaccounts";
pub(super) const POSTGRES_TYPE: &str = "microsoft.dbforpostgresql/flexibleservers";
pub(super) const MYSQL_TYPE: &str = "microsoft.dbformysql/flexibleservers";

pub(super) const STORAGE_API_VERSION: &str = "2023-05-01";
pub(super) const SQL_API_VERSION: &str = "2021-11-01";
pub(super) const POSTGRES_API_VERSION: &str = "2022-12-01";
pub(super) const MYSQL_API_VERSION: &str = "2022-01-01";
pub(super) const COSMOS_API_VERSION: &str = "2024-05-15";
pub(super) const ROLE_ASSIGNMENTS_API_VERSION: &str = "2022-04-01";

/// Most stores per read whose per-store ARM details are fetched (`AZURE_MAX_DETAILED_STORES`).
pub const AZURE_MAX_DETAILED_STORES: usize = 1000;
pub(super) const MAX_NAMED_CONTAINERS: usize = 10;
pub(super) const MAX_PUBLIC_CONTAINER_ENTRIES: usize = 20;
pub(super) const MAX_WARNING_PLACES: usize = 5;
pub(super) const LIST_MAX_PAGES: usize = 20;

pub(super) const GEO_REDUNDANT_SKUS: &[&str] = &[
    "standard_grs",
    "standard_ragrs",
    "standard_gzrs",
    "standard_ragzrs",
];

pub(super) const COSMOS_NON_SQL_CAPABILITIES: &[&str] = &[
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

pub(super) struct AzureDataRole {
    pub(super) name: &'static str,
    pub(super) level: &'static str,
    pub(super) kind: &'static str,
    pub(super) through_keys: bool,
}

pub(super) fn azure_data_role(role_id: &str) -> Option<AzureDataRole> {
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

pub(super) fn cosmos_data_role(role_id: &str) -> Option<(&'static str, &'static str)> {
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
pub(super) struct AzureReadApi {
    pub(super) key: &'static str,
    pub(super) what: &'static str,
    pub(super) permission: &'static str,
}

pub(super) const SUBSCRIPTIONS_API: AzureReadApi = AzureReadApi {
    key: "subscriptions",
    what: "subscriptions",
    permission: "Microsoft.Resources/subscriptions/read",
};
pub(super) const RESOURCE_GRAPH_API: AzureReadApi = AzureReadApi {
    key: "resource-graph",
    what: "data stores",
    permission: "Microsoft.ResourceGraph/resources/read",
};
pub(super) const CONTAINERS_API: AzureReadApi = AzureReadApi {
    key: "containers",
    what: "blob containers",
    permission: "Microsoft.Storage/storageAccounts/blobServices/containers/read",
};
pub(super) const BLOB_SERVICE_API: AzureReadApi = AzureReadApi {
    key: "blob-service",
    what: "blob soft delete and versioning",
    permission: "Microsoft.Storage/storageAccounts/blobServices/read",
};
pub(super) const SQL_FIREWALL_API: AzureReadApi = AzureReadApi {
    key: "sql-firewall",
    what: "SQL server firewall rules",
    permission: "Microsoft.Sql/servers/firewallRules/read",
};
pub(super) const SQL_ENCRYPTION_API: AzureReadApi = AzureReadApi {
    key: "sql-encryption",
    what: "transparent data encryption",
    permission: "Microsoft.Sql/servers/databases/transparentDataEncryption/read",
};
pub(super) const POSTGRES_FIREWALL_API: AzureReadApi = AzureReadApi {
    key: "postgres-firewall",
    what: "PostgreSQL firewall rules",
    permission: "Microsoft.DBforPostgreSQL/flexibleServers/firewallRules/read",
};
pub(super) const MYSQL_FIREWALL_API: AzureReadApi = AzureReadApi {
    key: "mysql-firewall",
    what: "MySQL firewall rules",
    permission: "Microsoft.DBforMySQL/flexibleServers/firewallRules/read",
};
pub(super) const COSMOS_ROLES_API: AzureReadApi = AzureReadApi {
    key: "cosmos-roles",
    what: "Cosmos DB data role assignments",
    permission: "Microsoft.DocumentDB/databaseAccounts/sqlRoleAssignments/read",
};
pub(super) const ROLE_ASSIGNMENTS_API: AzureReadApi = AzureReadApi {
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
pub(super) struct AzureContainer {
    pub(super) name: String,
    pub(super) public_access: String,
}

#[derive(Debug, Clone)]
pub(super) struct AzureRoleAssignment {
    pub(super) role_id: String,
    pub(super) principal_id: String,
    pub(super) principal_type: String,
    pub(super) scope: String,
    pub(super) scope_key: String,
}

#[derive(Debug, Clone)]
pub(super) struct AzureCosmosRoleAssignment {
    pub(super) role_id: String,
    pub(super) principal_id: String,
    pub(super) scope: String,
}

/// What a list of Azure's holds: all of it only when `is_whole`, as a read follows a long list
/// only so far.
pub(super) struct Listed<T> {
    pub(super) items: Vec<T>,
    pub(super) is_whole: bool,
}

pub(super) struct AzureStoreDraft {
    pub(super) resource_type: String,
    pub(super) row: Map<String, Value>,
    pub(super) arm_id: String,
    pub(super) id_key: String,
    pub(super) subscription_id: String,
    pub(super) read: CloudStoreRead,
    pub(super) server: Option<Map<String, Value>>,
    pub(super) server_key: Option<String>,
    /// A storage account's containers; none when they were not read.
    pub(super) containers: Option<Listed<AzureContainer>>,
    /// Who a Cosmos DB account gave its data roles to; none when that was not read.
    pub(super) cosmos_roles: Option<Listed<AzureCosmosRoleAssignment>>,
}

#[derive(Debug)]
pub(super) enum CallErr {
    Cloud(CloudError),
    BudgetSpent,
}

pub(super) enum Attempted<T> {
    Ok(T),
    Failed { budget_spent: bool },
}

pub(super) fn text_at(val: Option<&Value>) -> String {
    val.and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

pub(super) fn flag_at(val: Option<&Value>) -> Option<bool> {
    match val {
        Some(Value::Bool(b)) => Some(*b),
        Some(Value::String(s)) if s == "true" || s == "True" => Some(true),
        Some(Value::String(s)) if s == "false" || s == "False" => Some(false),
        _ => None,
    }
}

pub(super) fn number_or_null(val: Option<&Value>) -> Option<f64> {
    match val {
        Some(Value::Number(n)) => n.as_f64().filter(|v| v.is_finite()),
        Some(Value::String(s)) if !s.trim().is_empty() => {
            s.trim().parse::<f64>().ok().filter(|v| v.is_finite())
        }
        _ => None,
    }
}

pub(super) fn last_segment(id: &str) -> String {
    id.split('/')
        .rfind(|p| !p.is_empty())
        .unwrap_or("")
        .to_string()
}

pub(super) fn subscription_of(id: &str) -> String {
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

pub(super) fn normalize_location(value: &str) -> String {
    value.to_lowercase().split(' ').collect::<String>()
}

pub(super) fn is_all_addresses_range(start: &str, end: &str) -> bool {
    start.trim() == "0.0.0.0" && end.trim() == "255.255.255.255"
}

pub(super) fn is_all_addresses_cidr(value: &str) -> bool {
    matches!(value.trim(), "0.0.0.0/0" | "::/0")
}

pub(super) fn public_access_setting(value: &str) -> Option<bool> {
    match value.to_lowercase().as_str() {
        "enabled" => Some(true),
        "disabled" | "securedbyperimeter" => Some(false),
        _ => None,
    }
}

pub(super) fn describe_places(places: &[String]) -> String {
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

pub(super) struct IssueRecord {
    pub(super) api: AzureReadApi,
    pub(super) places: Vec<String>,
    pub(super) refused: bool,
    pub(super) reason: String,
}

#[derive(Default)]
pub(super) struct IssuesInner {
    pub(super) order: Vec<&'static str>,
    pub(super) by_api: HashMap<&'static str, IssueRecord>,
    pub(super) budget_spent: bool,
}

pub(super) struct AzureReadIssues {
    pub(super) inner: Mutex<IssuesInner>,
}

impl AzureReadIssues {
    pub(super) fn new() -> Self {
        Self {
            inner: Mutex::new(IssuesInner::default()),
        }
    }

    pub(super) async fn mark_budget_spent(&self) {
        self.inner.lock().await.budget_spent = true;
    }

    pub(super) async fn is_budget_spent(&self) -> bool {
        self.inner.lock().await.budget_spent
    }

    pub(super) async fn record(&self, api: AzureReadApi, place: &str, err: &CloudError) {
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

    pub(super) async fn get_warnings(&self) -> Vec<String> {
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

pub(super) async fn attempt<T, F, Fut>(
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

pub(super) struct ArmClient<'a> {
    pub(super) clouds: &'a Clouds,
    pub(super) management: String,
    pub(super) token: String,
    pub(super) secret: String,
    pub(super) budget: &'a ReadBudget,
}

impl<'a> ArmClient<'a> {
    pub(super) fn management_url(
        &self,
        id: &str,
        path: &str,
        api_version: &str,
    ) -> Result<String, CallErr> {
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

    pub(super) async fn get_json(&self, url: &str, step: &str) -> Result<Value, CallErr> {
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

    pub(super) async fn list_all(
        &self,
        first_url: String,
        step: &str,
    ) -> Result<Listed<Map<String, Value>>, CallErr> {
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
            let is_whole = next.is_empty();
            // What follows elsewhere, or where this came from, is not asked for.
            if is_whole || next == url || host_of(&next) != expected_host {
                return Ok(Listed { items, is_whole });
            }
            url = next;
        }
        Ok(Listed {
            items,
            is_whole: false,
        })
    }
}
