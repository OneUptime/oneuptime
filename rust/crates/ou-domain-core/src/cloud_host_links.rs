//! Which cloud VM a host is, and which host a cloud VM is (`#11013`, `#15071`): Node's
//! `packages/Common/Types/Cloud/CloudHostLink.ts`, which the Dashboard still shares, and the
//! answers of `CloudHostLinks.vmOfHost` and `hostOfVm`.
//!
//! A host's collector stamps its cloud identity (`cloud.provider`, `cloud.account.id`,
//! `cloud.region` and `host.id`, the cloud's own instance ID), which the Host keeps; a cloud
//! connection lists the VM. They are one machine only when all four agree: the provider, the
//! account, the Region (an Azure location written either way, "East US" or "eastus") and the
//! instance ID, each cloud's own (an EC2 instance ID, a Compute Engine instance's numeric ID, an
//! Azure VM's vmId). Never on a name, and never on a guess: a key two hosts claim (a cloned
//! machine) or two VMs share links nothing. A host under a Kubernetes cluster is a node, and is
//! never linked.

use std::collections::HashMap;

use serde_json::{json, Value};

/// A cloud resource, as the link reads it (`CloudResource`'s columns).
#[derive(Debug, Clone, Default)]
pub struct CloudMachineCandidate {
    pub id: String,
    pub name: String,
    pub cloud_provider: String,
    pub cloud_account_id: String,
    pub cloud_region: String,
    pub cloud_resource_type: String,
    pub provider_resource_id: String,
    pub telemetry_attributes: Option<Value>,
    pub cloud_properties: Option<Value>,
    pub is_archived: bool,
}

/// A host, as the link reads it (`Host`'s columns).
#[derive(Debug, Clone, Default)]
pub struct HostCloudCandidate {
    pub id: String,
    pub name: String,
    pub host_identifier: String,
    /// `host.id`: on a cloud VM, the cloud's own instance ID.
    pub host_id: String,
    pub cloud_provider: String,
    pub cloud_account_id: String,
    pub cloud_region: String,
    /// Set for a Kubernetes node: never linked.
    pub kubernetes_cluster_id: Option<String>,
    pub is_archived: bool,
}

/// The clouds whose VMs a host can be, as `CloudProvider` spells them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CloudHostProvider {
    Aws,
    Gcp,
    Azure,
}

impl CloudHostProvider {
    /// A provider as OpenTelemetry's `cloud.provider` and `CloudProvider` spell it
    /// (`readCloudHostProvider`).
    pub fn read(value: &str) -> Option<Self> {
        match value.trim().to_lowercase().as_str() {
            "aws" => Some(Self::Aws),
            "gcp" => Some(Self::Gcp),
            "azure" => Some(Self::Azure),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Aws => "aws",
            Self::Gcp => "gcp",
            Self::Azure => "azure",
        }
    }

    /// The resource type of the cloud's VMs, as the inventory spells it (`CLOUD_HOST_VM_TYPES`).
    pub fn vm_type(self) -> &'static str {
        match self {
            Self::Aws => "AWS::EC2::Instance",
            Self::Gcp => "gce_instance",
            Self::Azure => "Microsoft.Compute/virtualMachines",
        }
    }
}

/// A Compute Engine instance's numeric ID, as its telemetry stores it.
pub const GCE_INSTANCE_ID_ATTRIBUTE: &str = "resource.instance_id";
/// An Azure VM's vmId, as its inventory keeps it (`CloudResource.cloudProperties`).
pub const AZURE_VM_ID_PROPERTY: &str = "vmId";

/// One machine's identity in its cloud: what both sides must agree on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudMachineIdentity {
    pub provider: CloudHostProvider,
    pub account_id: String,
    pub region: String,
    pub instance_id: String,
}

impl CloudMachineIdentity {
    /// One identity as one key: `aws|123456789012|us-east-1|i-0abc...` (`getCloudMachineKey`).
    pub fn key(&self) -> String {
        format!(
            "{}|{}|{}|{}",
            self.provider.as_str(),
            self.account_id,
            self.region,
            self.instance_id
        )
    }
}

/// A Region as both sides are compared: lower case, without spaces, so an Azure location reads
/// the same as its display name (`normalizeCloudRegion`).
pub fn normalize_cloud_region(value: &str) -> String {
    value
        .trim()
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect()
}

/// An account, compared without case: an Azure subscription ID is a GUID
/// (`normalizeCloudAccount`).
pub fn normalize_cloud_account(value: &str) -> String {
    value.trim().to_lowercase()
}

fn all_hex(text: &str) -> bool {
    text.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'))
}

/// `^i-[0-9a-f]{8,17}$`
fn is_aws_instance_id(id: &str) -> bool {
    id.strip_prefix("i-")
        .is_some_and(|rest| (8..=17).contains(&rest.len()) && all_hex(rest))
}

/// `^[0-9]{1,20}$`
fn is_gce_instance_id(id: &str) -> bool {
    (1..=20).contains(&id.len()) && id.chars().all(|c| c.is_ascii_digit())
}

/// `^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$`
fn is_azure_vm_id(id: &str) -> bool {
    let parts: Vec<&str> = id.split('-').collect();
    parts.len() == 5
        && parts
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(part, len)| part.len() == len && all_hex(part))
}

/// Whether an ID is one its cloud gives an instance: what a host's `host.id` must be to be
/// compared at all; the machine-id the system detector stamps off a cloud is none of them
/// (`isCloudInstanceId`).
pub fn is_cloud_instance_id(provider: CloudHostProvider, instance_id: &str) -> bool {
    let id = instance_id.trim().to_lowercase();
    match provider {
        CloudHostProvider::Aws => is_aws_instance_id(&id),
        CloudHostProvider::Gcp => is_gce_instance_id(&id),
        CloudHostProvider::Azure => is_azure_vm_id(&id),
    }
}

fn identity_of(
    provider: Option<CloudHostProvider>,
    account_id: &str,
    region: &str,
    instance_id: &str,
) -> Option<CloudMachineIdentity> {
    let provider = provider?;
    let account_id = normalize_cloud_account(account_id);
    let region = normalize_cloud_region(region);
    let instance_id = instance_id.trim().to_lowercase();
    if account_id.is_empty()
        || region.is_empty()
        || instance_id.is_empty()
        || !is_cloud_instance_id(provider, &instance_id)
    {
        return None;
    }
    Some(CloudMachineIdentity {
        provider,
        account_id,
        region,
        instance_id,
    })
}

/// A host's identity in its cloud, from what its collector stamped; none for a host that
/// stamped none, a part of one, an ID its cloud does not give an instance, or a Kubernetes node
/// (`getCloudHostIdentity`).
pub fn cloud_host_identity(host: &HostCloudCandidate) -> Option<CloudMachineIdentity> {
    if host.kubernetes_cluster_id.is_some() || host.is_archived {
        return None;
    }
    identity_of(
        CloudHostProvider::read(&host.cloud_provider),
        &host.cloud_account_id,
        &host.cloud_region,
        &host.host_id,
    )
}

fn text_at<'a>(object: Option<&'a Value>, key: &str) -> &'a str {
    object
        .and_then(|value| value.get(key))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
}

/// A VM's own instance ID, each cloud's way; none when it keeps none, or is of no type a VM of
/// its cloud is (`getCloudVmInstanceId`).
pub fn cloud_vm_instance_id(vm: &CloudMachineCandidate) -> Option<String> {
    let provider = CloudHostProvider::read(&vm.cloud_provider)?;
    if vm.cloud_resource_type.trim() != provider.vm_type() {
        return None;
    }
    match provider {
        // An EC2 instance's ARN ends with ":instance/<its ID>".
        CloudHostProvider::Aws => {
            let arn = vm.provider_resource_id.trim().to_lowercase();
            let (_, id) = arn.rsplit_once(":instance/")?;
            is_aws_instance_id(id).then(|| id.to_string())
        }
        CloudHostProvider::Gcp => {
            let id = text_at(vm.telemetry_attributes.as_ref(), GCE_INSTANCE_ID_ATTRIBUTE);
            is_gce_instance_id(id).then(|| id.to_string())
        }
        CloudHostProvider::Azure => {
            let id = text_at(vm.cloud_properties.as_ref(), AZURE_VM_ID_PROPERTY).to_lowercase();
            is_azure_vm_id(&id).then_some(id)
        }
    }
}

/// A VM's identity in its cloud; none for anything that is no VM a host can be
/// (`getCloudVmIdentity`).
pub fn cloud_vm_identity(vm: &CloudMachineCandidate) -> Option<CloudMachineIdentity> {
    if vm.is_archived {
        return None;
    }
    identity_of(
        CloudHostProvider::read(&vm.cloud_provider),
        &vm.cloud_account_id,
        &vm.cloud_region,
        &cloud_vm_instance_id(vm)?,
    )
}

/// Each VM's host, by their row ids: only where exactly one host and exactly one VM have the
/// key. A key claimed twice on either side links nothing (`linkCloudHostsToVms`).
pub fn link_cloud_hosts_to_vms(
    hosts: &[HostCloudCandidate],
    vms: &[CloudMachineCandidate],
) -> HashMap<String, String> {
    fn add(map: &mut HashMap<String, Vec<String>>, key: String, id: &str) {
        let ids = map.entry(key).or_default();
        if !ids.iter().any(|known| known == id) {
            ids.push(id.to_string());
        }
    }
    let mut hosts_by_key: HashMap<String, Vec<String>> = HashMap::new();
    for host in hosts {
        if let Some(identity) = cloud_host_identity(host).filter(|_| !host.id.is_empty()) {
            add(&mut hosts_by_key, identity.key(), &host.id);
        }
    }
    let mut vms_by_key: HashMap<String, Vec<String>> = HashMap::new();
    for vm in vms {
        if let Some(identity) = cloud_vm_identity(vm).filter(|_| !vm.id.is_empty()) {
            add(&mut vms_by_key, identity.key(), &vm.id);
        }
    }
    vms_by_key
        .into_iter()
        .filter_map(|(key, vm_ids)| {
            match (vm_ids.as_slice(), hosts_by_key.get(&key).map(Vec::as_slice)) {
                ([vm_id], Some([host_id])) => Some((vm_id.clone(), host_id.clone())),
                _ => None,
            }
        })
        .collect()
}

/// The partition an AWS Region is in, as its ARNs name it: China's and GovCloud's Regions have
/// their own (`getAwsPartitionOfRegion`).
pub fn aws_partition_of_region(region: &str) -> &'static str {
    let name = region.trim().to_lowercase();
    if name.starts_with("cn-") {
        "aws-cn"
    } else if name.starts_with("us-gov-") {
        "aws-us-gov"
    } else if name.starts_with("us-isob-") {
        "aws-iso-b"
    } else if name.starts_with("us-iso-") {
        "aws-iso"
    } else {
        "aws"
    }
}

/// The ARN of the EC2 instance a host on EC2 is, in lower case: how its cloud resource is found
/// by its provider ID (`getEc2InstanceArn`).
pub fn ec2_instance_arn(identity: &CloudMachineIdentity) -> String {
    format!(
        "arn:{}:ec2:{}:{}:instance/{}",
        aws_partition_of_region(&identity.region),
        identity.region,
        identity.account_id,
        identity.instance_id
    )
}

fn or_else<'a>(value: &'a str, fallback: &'a str) -> &'a str {
    if value.is_empty() {
        fallback
    } else {
        value
    }
}

/// What a host's page is told of the VM it is (`CloudHostMachineJSON`): the keys the Dashboard
/// reads, as Node's `HostAPI` wrote them.
pub fn linked_vm_json(vm: &CloudMachineCandidate, identity: &CloudMachineIdentity) -> Value {
    json!({
        "cloudResourceId": vm.id,
        "name": or_else(&vm.name, &identity.instance_id).trim(),
        "provider": identity.provider.as_str(),
        "type": identity.provider.vm_type(),
        "accountId": or_else(&vm.cloud_account_id, &identity.account_id).trim(),
        "region": or_else(&vm.cloud_region, &identity.region).trim(),
        "instanceId": identity.instance_id,
    })
}

/// What a VM's page is told of the host it is (`CloudVmHostJSON`).
pub fn linked_host_json(host: &HostCloudCandidate) -> Value {
    json!({
        "hostId": host.id,
        "name": or_else(&host.name, &host.host_identifier).trim(),
        "hostIdentifier": host.host_identifier.trim(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const EC2_ID: &str = "i-0123456789abcdef0";
    const AZURE_ID: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";

    fn ec2_host(id: &str) -> HostCloudCandidate {
        HostCloudCandidate {
            id: id.to_string(),
            name: "web-1".to_string(),
            host_identifier: "web-1".to_string(),
            host_id: EC2_ID.to_string(),
            cloud_provider: "aws".to_string(),
            cloud_account_id: "123456789012".to_string(),
            cloud_region: "us-east-1".to_string(),
            ..HostCloudCandidate::default()
        }
    }

    fn ec2_vm(id: &str) -> CloudMachineCandidate {
        CloudMachineCandidate {
            id: id.to_string(),
            name: "web-1-ec2".to_string(),
            cloud_provider: "aws".to_string(),
            cloud_account_id: "123456789012".to_string(),
            cloud_region: "us-east-1".to_string(),
            cloud_resource_type: "AWS::EC2::Instance".to_string(),
            provider_resource_id: format!("arn:aws:ec2:us-east-1:123456789012:instance/{EC2_ID}"),
            ..CloudMachineCandidate::default()
        }
    }

    fn azure_host(id: &str) -> HostCloudCandidate {
        HostCloudCandidate {
            id: id.to_string(),
            host_id: AZURE_ID.to_uppercase(),
            cloud_provider: "Azure".to_string(),
            cloud_account_id: "SUB-1".to_string(),
            cloud_region: "East US".to_string(),
            ..HostCloudCandidate::default()
        }
    }

    fn azure_vm(id: &str) -> CloudMachineCandidate {
        CloudMachineCandidate {
            id: id.to_string(),
            cloud_provider: "azure".to_string(),
            cloud_account_id: "sub-1".to_string(),
            cloud_region: "eastus".to_string(),
            cloud_resource_type: "Microsoft.Compute/virtualMachines".to_string(),
            cloud_properties: Some(json!({ "vmId": AZURE_ID })),
            ..CloudMachineCandidate::default()
        }
    }

    fn gce_vm(id: &str, instance: &str) -> CloudMachineCandidate {
        CloudMachineCandidate {
            id: id.to_string(),
            cloud_provider: "gcp".to_string(),
            cloud_account_id: "my-project".to_string(),
            cloud_region: "europe-west1".to_string(),
            cloud_resource_type: "gce_instance".to_string(),
            telemetry_attributes: Some(json!({ "resource.instance_id": instance })),
            ..CloudMachineCandidate::default()
        }
    }

    fn gce_host(id: &str, instance: &str) -> HostCloudCandidate {
        HostCloudCandidate {
            id: id.to_string(),
            host_id: instance.to_string(),
            cloud_provider: "gcp".to_string(),
            cloud_account_id: "My-Project".to_string(),
            cloud_region: "europe-west1".to_string(),
            ..HostCloudCandidate::default()
        }
    }

    #[test]
    fn a_host_and_the_vm_it_is_are_linked_in_each_cloud() {
        let links = link_cloud_hosts_to_vms(
            &[
                ec2_host("h-aws"),
                azure_host("h-azure"),
                gce_host("h-gcp", "4567890123456789012"),
            ],
            &[
                ec2_vm("v-aws"),
                azure_vm("v-azure"),
                gce_vm("v-gcp", "4567890123456789012"),
            ],
        );
        assert_eq!(links.len(), 3, "{links:?}");
        assert_eq!(links.get("v-aws").map(String::as_str), Some("h-aws"));
        assert_eq!(links.get("v-azure").map(String::as_str), Some("h-azure"));
        assert_eq!(links.get("v-gcp").map(String::as_str), Some("h-gcp"));
    }

    #[test]
    fn a_resource_of_another_type_is_no_vm_a_host_can_be() {
        for kind in ["aws_ec2_instance", "AWS::EC2::Volume", "aws::ec2::instance"] {
            let vm = CloudMachineCandidate {
                cloud_resource_type: kind.to_string(),
                ..ec2_vm("v")
            };
            assert_eq!(cloud_vm_instance_id(&vm), None, "{kind}");
        }
        let disk = CloudMachineCandidate {
            cloud_resource_type: "compute.googleapis.com/Disk".to_string(),
            ..gce_vm("v", "123")
        };
        assert_eq!(cloud_vm_identity(&disk), None);
    }

    #[test]
    fn an_id_its_cloud_gives_no_instance_is_never_compared() {
        assert!(is_cloud_instance_id(CloudHostProvider::Aws, " I-0123ABCD "));
        assert!(!is_cloud_instance_id(CloudHostProvider::Aws, "i-0123abc"));
        assert!(!is_cloud_instance_id(
            CloudHostProvider::Aws,
            "i-0123456789abcdef0123"
        ));
        assert!(!is_cloud_instance_id(CloudHostProvider::Aws, "web-1"));
        assert!(is_cloud_instance_id(
            CloudHostProvider::Gcp,
            "12345678901234567890"
        ));
        assert!(!is_cloud_instance_id(
            CloudHostProvider::Gcp,
            "123456789012345678901"
        ));
        assert!(!is_cloud_instance_id(CloudHostProvider::Gcp, "12a"));
        assert!(is_cloud_instance_id(CloudHostProvider::Azure, AZURE_ID));
        assert!(!is_cloud_instance_id(CloudHostProvider::Azure, "vm-uuid-1"));
        // The machine-id the system detector stamps off a cloud.
        let off_cloud = HostCloudCandidate {
            host_id: "4c4c4544004c4b10804bc4c04f4e4b32".to_string(),
            ..ec2_host("h")
        };
        assert_eq!(cloud_host_identity(&off_cloud), None);
    }

    #[test]
    fn all_four_parts_must_agree() {
        let host = ec2_host("h");
        for vm in [
            CloudMachineCandidate {
                cloud_account_id: "999999999999".to_string(),
                ..ec2_vm("v")
            },
            CloudMachineCandidate {
                cloud_region: "eu-west-1".to_string(),
                ..ec2_vm("v")
            },
            CloudMachineCandidate {
                provider_resource_id:
                    "arn:aws:ec2:us-east-1:123456789012:instance/i-0fffffffffffffff0".to_string(),
                ..ec2_vm("v")
            },
            CloudMachineCandidate {
                cloud_provider: "gcp".to_string(),
                ..ec2_vm("v")
            },
        ] {
            assert!(
                link_cloud_hosts_to_vms(std::slice::from_ref(&host), std::slice::from_ref(&vm))
                    .is_empty(),
                "{vm:?}"
            );
        }
        // A part missing on either side links nothing either.
        let no_region = HostCloudCandidate {
            cloud_region: " ".to_string(),
            ..ec2_host("h")
        };
        assert!(link_cloud_hosts_to_vms(&[no_region], &[ec2_vm("v")]).is_empty());
    }

    #[test]
    fn a_key_claimed_twice_on_either_side_links_nothing() {
        let cloned = link_cloud_hosts_to_vms(&[ec2_host("h1"), ec2_host("h2")], &[ec2_vm("v")]);
        assert!(cloned.is_empty(), "{cloned:?}");
        let twice = link_cloud_hosts_to_vms(&[ec2_host("h")], &[ec2_vm("v1"), ec2_vm("v2")]);
        assert!(twice.is_empty(), "{twice:?}");
        // The same host read twice is one claim.
        let again = link_cloud_hosts_to_vms(&[ec2_host("h"), ec2_host("h")], &[ec2_vm("v")]);
        assert_eq!(again.get("v").map(String::as_str), Some("h"));
    }

    #[test]
    fn a_kubernetes_node_or_an_archived_record_is_never_linked() {
        let node = HostCloudCandidate {
            kubernetes_cluster_id: Some("k".to_string()),
            ..ec2_host("h")
        };
        let archived_host = HostCloudCandidate {
            is_archived: true,
            ..ec2_host("h")
        };
        let archived_vm = CloudMachineCandidate {
            is_archived: true,
            ..ec2_vm("v")
        };
        assert!(link_cloud_hosts_to_vms(&[node], &[ec2_vm("v")]).is_empty());
        assert!(link_cloud_hosts_to_vms(&[archived_host], &[ec2_vm("v")]).is_empty());
        assert!(link_cloud_hosts_to_vms(&[ec2_host("h")], &[archived_vm]).is_empty());
    }

    #[test]
    fn an_ec2_instance_is_found_by_the_arn_of_its_partition() {
        let identity = |region: &str| CloudMachineIdentity {
            provider: CloudHostProvider::Aws,
            account_id: "123456789012".to_string(),
            region: region.to_string(),
            instance_id: EC2_ID.to_string(),
        };
        assert_eq!(
            ec2_instance_arn(&identity("us-east-1")),
            format!("arn:aws:ec2:us-east-1:123456789012:instance/{EC2_ID}")
        );
        for (region, partition) in [
            ("cn-north-1", "aws-cn"),
            ("us-gov-west-1", "aws-us-gov"),
            ("us-isob-east-1", "aws-iso-b"),
            ("us-iso-east-1", "aws-iso"),
        ] {
            assert!(
                ec2_instance_arn(&identity(region)).starts_with(&format!("arn:{partition}:ec2:")),
                "{region}"
            );
        }
    }

    #[test]
    fn the_pages_are_told_what_the_dashboard_reads() {
        let host = ec2_host("h");
        let vm = CloudMachineCandidate {
            name: String::new(),
            cloud_region: String::new(),
            ..ec2_vm("v")
        };
        let identity = cloud_host_identity(&host);
        assert!(identity.is_some());
        if let Some(identity) = identity {
            assert_eq!(
                linked_vm_json(&vm, &identity),
                json!({
                    "cloudResourceId": "v",
                    "name": EC2_ID,
                    "provider": "aws",
                    "type": "AWS::EC2::Instance",
                    "accountId": "123456789012",
                    "region": "us-east-1",
                    "instanceId": EC2_ID,
                })
            );
        }
        let unnamed = HostCloudCandidate {
            name: String::new(),
            host_identifier: " web-1 ".to_string(),
            ..host
        };
        assert_eq!(
            linked_host_json(&unnamed),
            json!({ "hostId": "h", "name": "web-1", "hostIdentifier": "web-1" })
        );
    }
}
