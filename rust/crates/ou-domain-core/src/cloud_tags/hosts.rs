//! Which host a cloud VM is (Node's `Types/Cloud/CloudHostLink` and `CloudHostLinks`'
//! `hostsOfVms`), for the environment a VM's missing tag is suggested from: the deployment
//! environment the host it is reports.
//!
//! A host is a VM only when all four of what its collector stamped agree with what the cloud
//! connection lists - the provider, the account, the Region (an Azure location written either
//! way) and the cloud's own instance ID - never on a name alone, and never on a guess: a key
//! two hosts claim, or two VMs share, links nothing. A Kubernetes node is never linked.

use ou_model_hooks::js;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use uuid::Uuid;

/// The most hosts one read of a batch of IDs returns.
const HOSTS_PER_READ: i64 = 1000;

/// The IDs one read of hosts asks for at most.
const IDS_PER_READ: usize = 500;

/// A Compute Engine instance's numeric ID, as its telemetry stores it.
pub const GCE_INSTANCE_ID_ATTRIBUTE: &str = "resource.instance_id";

/// An Azure VM's vmId, as its inventory keeps it.
pub const AZURE_VM_ID_PROPERTY: &str = "vmId";

/// The resource type of each cloud's VMs, as the inventory spells it.
pub fn vm_type(provider: &str) -> Option<&'static str> {
    match provider {
        "aws" => Some("AWS::EC2::Instance"),
        "gcp" => Some("gce_instance"),
        "azure" => Some("Microsoft.Compute/virtualMachines"),
        _ => None,
    }
}

/// `readCloudHostProvider`: the provider as OpenTelemetry's `cloud.provider` spells it.
fn read_provider(value: &str) -> Option<&'static str> {
    match js::trim(value).to_lowercase().as_str() {
        "aws" => Some("aws"),
        "gcp" => Some("gcp"),
        "azure" => Some("azure"),
        _ => None,
    }
}

/// `isCloudHostVmType`: whether a resource of this provider and type is a VM a host can be.
pub fn is_vm_type(provider: &str, resource_type: &str) -> bool {
    read_provider(provider)
        .and_then(vm_type)
        .is_some_and(|wanted| js::trim(resource_type) == wanted)
}

/// What a cloud connection lists of a VM (`CloudVmFacts`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VmFacts {
    /// Its `CloudResource` row.
    pub id: String,
    /// Its cloud.
    pub provider: String,
    /// Its type.
    pub resource_type: String,
    /// Its account's id in its cloud.
    pub account_id: String,
    /// Its Region.
    pub region: String,
    /// Its id in its cloud.
    pub provider_resource_id: String,
    /// Its telemetry attributes.
    pub telemetry_attributes: Option<Value>,
    /// Its inventory's properties.
    pub properties: Option<Value>,
    /// Whether it is archived.
    pub is_archived: bool,
}

/// What a host carries of its machine (`CloudHostFacts`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostFacts {
    /// Its `Host` row.
    pub id: String,
    /// `host.id`: on a cloud VM, the cloud's own instance ID.
    pub host_id: String,
    /// Its cloud.
    pub cloud_provider: String,
    /// Its account.
    pub cloud_account_id: String,
    /// Its Region.
    pub cloud_region: String,
    /// Set for a Kubernetes node: never linked.
    pub kubernetes_cluster_id: Option<String>,
    /// Whether it is archived.
    pub is_archived: bool,
    /// Its display name, if set.
    pub name: String,
    /// `host.name`: what its metrics are filed under.
    pub host_identifier: String,
}

/// The host a VM is, as right-sizing names it (`CloudLinkedHost`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedHost {
    /// Its `Host` row id.
    pub id: String,
    /// Its display name, else its `host_identifier`.
    pub name: String,
    /// `host.name`: what its metrics are filed under.
    pub host_identifier: String,
}

fn is_hex(text: &str) -> bool {
    text.chars()
        .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

/// `^i-[0-9a-f]{8,17}$`.
fn is_aws_instance_id(id: &str) -> bool {
    id.strip_prefix("i-")
        .is_some_and(|rest| (8..=17).contains(&rest.len()) && is_hex(rest))
}

/// `^[0-9]{1,20}$`.
fn is_gce_instance_id(id: &str) -> bool {
    (1..=20).contains(&id.len()) && id.chars().all(|c| c.is_ascii_digit())
}

/// `^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$`.
fn is_azure_vm_id(id: &str) -> bool {
    let parts: Vec<&str> = id.split('-').collect();
    parts.len() == 5
        && parts
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(part, length)| part.len() == length && is_hex(part))
}

/// `isCloudInstanceId`: whether an ID is one its cloud gives an instance.
fn is_instance_id(provider: &str, instance_id: &str) -> bool {
    let id = js::trim(instance_id).to_lowercase();
    match provider {
        "aws" => is_aws_instance_id(&id),
        "gcp" => is_gce_instance_id(&id),
        "azure" => is_azure_vm_id(&id),
        _ => false,
    }
}

/// `normalizeCloudRegion`: lower case, without white space ("East US" is "eastus").
fn normalize_region(value: &str) -> String {
    js::trim(value)
        .to_lowercase()
        .chars()
        .filter(|c| !js::is_space(*c))
        .collect()
}

/// One machine's identity in its cloud: `provider|account|region|instance`.
fn identity_key(
    provider: Option<&str>,
    account_id: &str,
    region: &str,
    instance_id: &str,
) -> Option<String> {
    let provider = provider?;
    let account = js::trim(account_id).to_lowercase();
    let region = normalize_region(region);
    let instance = js::trim(instance_id).to_lowercase();
    if account.is_empty()
        || region.is_empty()
        || instance.is_empty()
        || !is_instance_id(provider, &instance)
    {
        return None;
    }
    Some([provider, &account, &region, &instance].join("|"))
}

/// `getCloudHostIdentity`.
fn host_key(host: &HostFacts) -> Option<String> {
    if host.kubernetes_cluster_id.is_some() || host.is_archived {
        return None;
    }
    identity_key(
        read_provider(&host.cloud_provider),
        &host.cloud_account_id,
        &host.cloud_region,
        &host.host_id,
    )
}

fn text_of(value: Option<&Value>, key: &str) -> String {
    value
        .and_then(|object| object.get(key))
        .and_then(Value::as_str)
        .map(|text| js::trim(text).to_string())
        .unwrap_or_default()
}

/// `getCloudVmInstanceId`: a VM's own instance ID, each cloud's way.
pub fn vm_instance_id(vm: &VmFacts) -> Option<String> {
    let provider = read_provider(&vm.provider)?;
    if Some(js::trim(&vm.resource_type)) != vm_type(provider) {
        return None;
    }
    match provider {
        "aws" => {
            let id = js::trim(&vm.provider_resource_id).to_lowercase();
            let (_, tail) = id.rsplit_once(":instance/")?;
            is_aws_instance_id(tail).then(|| tail.to_string())
        }
        "gcp" => {
            let id = text_of(vm.telemetry_attributes.as_ref(), GCE_INSTANCE_ID_ATTRIBUTE);
            is_gce_instance_id(&id).then_some(id)
        }
        "azure" => {
            let id = text_of(vm.properties.as_ref(), AZURE_VM_ID_PROPERTY).to_lowercase();
            is_azure_vm_id(&id).then_some(id)
        }
        _ => None,
    }
}

/// `getCloudVmIdentity`.
fn vm_key(vm: &VmFacts) -> Option<String> {
    if vm.is_archived {
        return None;
    }
    let instance = vm_instance_id(vm)?;
    identity_key(
        read_provider(&vm.provider),
        &vm.account_id,
        &vm.region,
        &instance,
    )
}

/// `linkCloudHostsToVms`: each VM's host, by their row ids - only where exactly one host and
/// exactly one VM have the key.
pub fn link_hosts_to_vms(hosts: &[HostFacts], vms: &[VmFacts]) -> BTreeMap<String, String> {
    let mut hosts_by_key: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    let mut vms_by_key: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for host in hosts {
        if let Some(key) = host_key(host).filter(|_| !host.id.is_empty()) {
            let ids = hosts_by_key.entry(key).or_default();
            if !ids.contains(&host.id.as_str()) {
                ids.push(&host.id);
            }
        }
    }
    for vm in vms {
        if let Some(key) = vm_key(vm).filter(|_| !vm.id.is_empty()) {
            let ids = vms_by_key.entry(key).or_default();
            if !ids.contains(&vm.id.as_str()) {
                ids.push(&vm.id);
            }
        }
    }
    let mut links = BTreeMap::new();
    for (key, vm_ids) in vms_by_key {
        if let (Some([host]), [vm]) = (hosts_by_key.get(&key).map(Vec::as_slice), vm_ids.as_slice())
        {
            links.insert((*vm).to_string(), (*host).to_string());
        }
    }
    links
}

/// The project's hosts with any of these `host.id`s, read as OneUptime.
async fn read_hosts_by_instance_ids(
    pool: &PgPool,
    project_id: Uuid,
    instance_ids: &[String],
) -> Result<Vec<HostFacts>, sqlx::Error> {
    let mut ids: Vec<String> = Vec::new();
    for id in instance_ids {
        let id = js::trim(id).to_lowercase();
        if !id.is_empty() && !ids.contains(&id) {
            ids.push(id);
        }
    }
    let mut hosts = Vec::new();
    for batch in ids.chunks(IDS_PER_READ) {
        let rows = sqlx::query(
            r#"SELECT "_id"::text AS "id", "name", "hostId", "cloudProvider", "cloudAccountId",
                      "cloudRegion", "kubernetesClusterId"::text AS "kubernetesClusterId",
                      "isArchived", "hostIdentifier"
               FROM "Host"
               WHERE "projectId" = $1 AND LOWER("hostId") = ANY($2) AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(batch)
        .bind(HOSTS_PER_READ)
        .fetch_all(pool)
        .await?;
        for row in rows {
            hosts.push(HostFacts {
                id: row.try_get("id")?,
                name: row
                    .try_get::<Option<String>, _>("name")?
                    .unwrap_or_default(),
                host_id: row
                    .try_get::<Option<String>, _>("hostId")?
                    .unwrap_or_default(),
                cloud_provider: row
                    .try_get::<Option<String>, _>("cloudProvider")?
                    .unwrap_or_default(),
                cloud_account_id: row
                    .try_get::<Option<String>, _>("cloudAccountId")?
                    .unwrap_or_default(),
                cloud_region: row
                    .try_get::<Option<String>, _>("cloudRegion")?
                    .unwrap_or_default(),
                kubernetes_cluster_id: row.try_get("kubernetesClusterId")?,
                is_archived: row
                    .try_get::<Option<bool>, _>("isArchived")?
                    .unwrap_or(false),
                host_identifier: row
                    .try_get::<Option<String>, _>("hostIdentifier")?
                    .unwrap_or_default(),
            });
        }
    }
    Ok(hosts)
}

/// `hostsOfVms`: each VM's host, by the VM's row id - the hosts whose `host.id` is one of the
/// VMs' instance IDs, linked where provider, account, Region and instance ID agree and nothing
/// else claims them - its host's row id.
pub async fn hosts_of_vms(
    pool: &PgPool,
    project_id: Uuid,
    vms: &[VmFacts],
) -> Result<BTreeMap<String, String>, sqlx::Error> {
    Ok(linked_hosts_of_vms(pool, project_id, vms)
        .await?
        .into_iter()
        .map(|(vm_id, host)| (vm_id, host.id))
        .collect())
}

/// `CloudHostLinks.hostsOfVms`: each VM's linked host (row id, display name, and
/// `hostIdentifier` for host memory reads), keyed by the VM's `CloudResource` row id.
pub async fn linked_hosts_of_vms(
    pool: &PgPool,
    project_id: Uuid,
    vms: &[VmFacts],
) -> Result<BTreeMap<String, LinkedHost>, sqlx::Error> {
    let instance_ids: Vec<String> = vms
        .iter()
        .filter(|vm| vm_key(vm).is_some())
        .filter_map(vm_instance_id)
        .collect();
    if instance_ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let hosts = read_hosts_by_instance_ids(pool, project_id, &instance_ids).await?;
    let links = link_hosts_to_vms(&hosts, vms);
    let mut by_id: BTreeMap<&str, &HostFacts> = BTreeMap::new();
    for host in &hosts {
        by_id.insert(host.id.as_str(), host);
    }
    let mut result = BTreeMap::new();
    for (vm_id, host_id) in links {
        if let Some(host) = by_id.get(host_id.as_str()) {
            let identifier = js::trim(&host.host_identifier).to_string();
            if !identifier.is_empty() {
                let name = {
                    let trimmed = js::trim(&host.name);
                    if trimmed.is_empty() {
                        identifier.clone()
                    } else {
                        trimmed.to_string()
                    }
                };
                result.insert(
                    vm_id,
                    LinkedHost {
                        id: host.id.clone(),
                        name,
                        host_identifier: identifier,
                    },
                );
            }
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ec2(id: &str, instance: &str) -> VmFacts {
        VmFacts {
            id: id.to_string(),
            provider: "aws".to_string(),
            resource_type: "AWS::EC2::Instance".to_string(),
            account_id: "123456789012".to_string(),
            region: "us-east-1".to_string(),
            provider_resource_id: format!("arn:aws:ec2:us-east-1:123456789012:instance/{instance}"),
            ..VmFacts::default()
        }
    }

    fn host(id: &str, instance: &str) -> HostFacts {
        HostFacts {
            id: id.to_string(),
            host_id: instance.to_string(),
            cloud_provider: "AWS".to_string(),
            cloud_account_id: "123456789012".to_string(),
            cloud_region: "us-east-1".to_string(),
            host_identifier: format!("{id}.internal"),
            ..HostFacts::default()
        }
    }

    #[test]
    fn a_host_is_a_vm_only_when_all_four_agree_and_nothing_else_claims_them() {
        let vms = vec![
            ec2("vm-1", "i-0123456789abcdef0"),
            ec2("vm-2", "i-0fedcba9876543210"),
        ];
        let hosts = vec![
            host("h-1", "i-0123456789abcdef0"),
            host("h-2", "i-0fedcba9876543210"),
            host("h-3", "i-0fedcba9876543210"),
        ];
        let links = link_hosts_to_vms(&hosts, &vms);
        assert_eq!(links.get("vm-1").map(String::as_str), Some("h-1"));
        assert_eq!(links.get("vm-2"), None, "two hosts claim it");
        let mut node = host("h-4", "i-0123456789abcdef0");
        node.kubernetes_cluster_id = Some("k".to_string());
        assert!(link_hosts_to_vms(&[node], &vms[..1]).is_empty());
        let azure = VmFacts {
            id: "vm-3".to_string(),
            provider: "azure".to_string(),
            resource_type: "Microsoft.Compute/virtualMachines".to_string(),
            account_id: "S".to_string(),
            region: "eastus".to_string(),
            properties: Some(json!({"vmId": "0D9F7E7A-1111-2222-3333-444455556666"})),
            ..VmFacts::default()
        };
        assert_eq!(
            vm_instance_id(&azure).as_deref(),
            Some("0d9f7e7a-1111-2222-3333-444455556666")
        );
        let azure_host = HostFacts {
            id: "h-5".to_string(),
            host_id: "0d9f7e7a-1111-2222-3333-444455556666".to_string(),
            cloud_provider: "azure".to_string(),
            cloud_account_id: "s".to_string(),
            cloud_region: "East US".to_string(),
            ..HostFacts::default()
        };
        assert_eq!(
            link_hosts_to_vms(&[azure_host], &[azure])
                .get("vm-3")
                .map(String::as_str),
            Some("h-5")
        );
        assert!(is_vm_type("GCP", "gce_instance"));
        assert!(!is_vm_type("gcp", "gce_disk"));
    }
}
