//! Which resource a saving's change is made to, as its cloud names it (Node's
//! `CloudSavingsTarget` and `read{Aws,Azure,Gcp}SavingsTarget` in
//! `Types/Cloud/CloudSavingsAction.ts`). Stored on each action's `target` column with
//! Node's keys, so an action Node made is read back as it was written.

use serde::{Deserialize, Serialize};

/// The clouds OneUptime acts in, as `CloudProvider` stores them.
pub const AWS: &str = "aws";
/// Azure, as `CloudProvider` stores it.
pub const AZURE: &str = "azure";
/// Google Cloud, as `CloudProvider` stores it.
pub const GCP: &str = "gcp";

/// What kind of thing in the cloud a change is made to.
pub const TYPE_INSTANCE: &str = "Instance";
/// An RDS database.
pub const TYPE_DATABASE: &str = "Database";
/// A disk.
pub const TYPE_VOLUME: &str = "Volume";
/// A snapshot.
pub const TYPE_SNAPSHOT: &str = "Snapshot";
/// An image.
pub const TYPE_IMAGE: &str = "Image";
/// A public address.
pub const TYPE_ADDRESS: &str = "Address";

/// The resource a change is made to: what the cloud's API names it by, and where it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    /// `aws`, `azure` or `gcp`.
    pub provider: String,
    /// `Instance`, `Database`, `Volume`, `Snapshot`, `Image` or `Address`.
    #[serde(rename = "type")]
    pub target_type: String,
    /// AWS: `i-...`, an RDS identifier. Azure and Google Cloud: its name.
    pub id: String,
    /// AWS: its Region. Google Cloud: its zone, Region or `global`. Azure: empty.
    #[serde(default)]
    pub location: String,
    /// AWS: its account. Azure: its subscription. Google Cloud: its project.
    #[serde(default)]
    pub account: String,
    /// Azure: its resource group.
    #[serde(
        rename = "resourceGroup",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub resource_group: Option<String>,
    /// Azure: its full ARM id.
    #[serde(rename = "armId", default, skip_serializing_if = "Option::is_none")]
    pub arm_id: Option<String>,
    /// Google Cloud: `zone`, `region` or `global`.
    #[serde(rename = "gcpScope", default, skip_serializing_if = "Option::is_none")]
    pub gcp_scope: Option<String>,
}

fn is_lower_hex(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `^(i|vol|snap|eipalloc)-[0-9a-f]{8,17}$`: the type it names, or `None`.
fn aws_id_type(value: &str) -> Option<&'static str> {
    let (prefix, rest) = value.split_once('-')?;
    let target_type = match prefix {
        "i" => TYPE_INSTANCE,
        "vol" => TYPE_VOLUME,
        "snap" => TYPE_SNAPSHOT,
        "eipalloc" => TYPE_ADDRESS,
        _ => return None,
    };
    ((8..=17).contains(&rest.len()) && is_lower_hex(rest)).then_some(target_type)
}

/// `^[A-Za-z][A-Za-z0-9-]{0,62}$`: an RDS identifier.
fn is_rds_identifier(value: &str) -> bool {
    let mut chars = value.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic())
        && value.len() <= 63
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// `^[a-z]{2}(-[a-z]+)+-\d{1,2}$`: an AWS Region.
pub fn is_aws_region(value: &str) -> bool {
    let parts: Vec<&str> = value.split('-').collect();
    if parts.len() < 3 {
        return false;
    }
    let first_ok = parts[0].len() == 2 && parts[0].bytes().all(|b| b.is_ascii_lowercase());
    let last = parts[parts.len() - 1];
    let last_ok = (1..=2).contains(&last.len()) && last.bytes().all(|b| b.is_ascii_digit());
    let middle_ok = parts[1..parts.len() - 1]
        .iter()
        .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_lowercase()));
    first_ok && last_ok && middle_ok
}

fn is_aws_account(value: &str) -> bool {
    value.len() == 12 && value.bytes().all(|b| b.is_ascii_digit())
}

fn aws_target(target_type: &str, id: &str, region: &str, account: &str) -> Option<Target> {
    let region = region.trim().to_lowercase();
    if !is_aws_region(&region) || (!account.is_empty() && !is_aws_account(account)) {
        return None;
    }
    Some(Target {
        provider: AWS.to_string(),
        target_type: target_type.to_string(),
        id: id.to_string(),
        location: region,
        account: account.to_string(),
        resource_group: None,
        arm_id: None,
        gcp_scope: None,
    })
}

/// An AWS resource from its ARN, or from its bare id with the Region and account the
/// resource names: an EC2 instance, an EBS volume or snapshot, an Elastic IP's allocation,
/// an RDS DB instance.
pub fn read_aws(resource_id: &str, region: &str, account: &str) -> Option<Target> {
    let value = resource_id.trim();
    let parts: Vec<&str> = value.split(':').collect();
    if parts.len() >= 6 && parts[0] == "arn" {
        let service = parts[2];
        let arn_region = if parts[3].is_empty() {
            region
        } else {
            parts[3]
        };
        let arn_account = if parts[4].is_empty() {
            account
        } else {
            parts[4]
        };
        let resource = parts[5..].join(":");
        if service == "rds" {
            let identifier = resource.strip_prefix("db:")?;
            return is_rds_identifier(identifier)
                .then(|| aws_target(TYPE_DATABASE, identifier, arn_region, arn_account))
                .flatten();
        }
        if service != "ec2" {
            return None;
        }
        let (kind, id) = resource.split_once('/')?;
        let target_type = match kind {
            "instance" => TYPE_INSTANCE,
            "volume" => TYPE_VOLUME,
            "snapshot" => TYPE_SNAPSHOT,
            "elastic-ip" => TYPE_ADDRESS,
            _ => return None,
        };
        aws_id_type(id)?;
        return aws_target(target_type, id, arn_region, arn_account);
    }
    let target_type = aws_id_type(value)?;
    aws_target(target_type, value, region, account)
}

fn is_guid(value: &str) -> bool {
    let parts: Vec<&str> = value.split('-').collect();
    parts.len() == 5
        && [8usize, 4, 4, 4, 12]
            .iter()
            .zip(parts.iter())
            .all(|(len, part)| part.len() == *len && part.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// An Azure resource from its ARM id: a VM, a managed disk, a snapshot or a public IP
/// address. ARM ids are not case sensitive; the provider and type are matched so, the
/// names kept as written.
pub fn read_azure(resource_id: &str) -> Option<Target> {
    let value = resource_id.trim();
    if value.contains("..") {
        return None;
    }
    let parts: Vec<&str> = value.split('/').collect();
    // "", subscriptions, {sub}, resourceGroups, {rg}, providers, {ns}, {type}, {name}
    if parts.len() != 9
        || !parts[0].is_empty()
        || !parts[1].eq_ignore_ascii_case("subscriptions")
        || !parts[3].eq_ignore_ascii_case("resourceGroups")
        || !parts[5].eq_ignore_ascii_case("providers")
    {
        return None;
    }
    let (subscription, group, namespace, kind, name) =
        (parts[2], parts[4], parts[6], parts[7], parts[8]);
    let bad_segment = |s: &str, max: usize| s.is_empty() || s.len() > max || s.contains(['?', '#']);
    if !is_guid(subscription)
        || bad_segment(group, 90)
        || bad_segment(name, 80)
        || namespace.is_empty()
        || !namespace
            .chars()
            .all(|c| c.is_ascii_alphabetic() || c == '.')
        || kind.is_empty()
        || !kind.chars().all(|c| c.is_ascii_alphabetic())
    {
        return None;
    }
    let target_type = match format!("{namespace}/{kind}").to_lowercase().as_str() {
        "microsoft.compute/virtualmachines" => TYPE_INSTANCE,
        "microsoft.compute/disks" => TYPE_VOLUME,
        "microsoft.compute/snapshots" => TYPE_SNAPSHOT,
        "microsoft.network/publicipaddresses" => TYPE_ADDRESS,
        _ => return None,
    };
    Some(Target {
        provider: AZURE.to_string(),
        target_type: target_type.to_string(),
        id: name.to_string(),
        location: String::new(),
        account: subscription.to_lowercase(),
        resource_group: Some(group.to_string()),
        arm_id: Some(value.to_string()),
        gcp_scope: None,
    })
}

/// `^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$`: a Google Cloud name.
fn is_gcp_name(value: &str) -> bool {
    let ok_char = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    let bytes = value.as_bytes();
    match bytes {
        [] => false,
        [only] => ok_char(*only),
        [first, middle @ .., last] => {
            bytes.len() <= 63
                && ok_char(*first)
                && ok_char(*last)
                && middle.iter().all(|b| ok_char(*b) || *b == b'-')
        }
    }
}

/// `^[a-z][a-z0-9-]{4,28}[a-z0-9]$`: a Google Cloud project.
fn is_gcp_project(value: &str) -> bool {
    let bytes = value.as_bytes();
    let [first, middle @ .., last] = bytes else {
        return false;
    };
    (6..=30).contains(&bytes.len())
        && first.is_ascii_lowercase()
        && (last.is_ascii_lowercase() || last.is_ascii_digit())
        && middle
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// `^[a-z]+-[a-z]+\d+(-[a-z])?$`: a zone or a Region.
fn is_gcp_location(value: &str) -> bool {
    let parts: Vec<&str> = value.split('-').collect();
    let letters = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase());
    let region_part = |s: &str| {
        let digits_at = s.find(|c: char| c.is_ascii_digit());
        match digits_at {
            Some(at) if at > 0 => letters(&s[..at]) && s[at..].bytes().all(|b| b.is_ascii_digit()),
            _ => false,
        }
    };
    match parts.as_slice() {
        [a, b] => letters(a) && region_part(b),
        [a, b, c] => letters(a) && region_part(b) && c.len() == 1 && letters(c),
        _ => false,
    }
}

/// A Google Cloud resource from its full resource name:
/// `//compute.googleapis.com/projects/p/zones/z/instances/i`, a zone's or a Region's disk, a
/// Region's or the global address, an image.
pub fn read_gcp(resource_id: &str) -> Option<Target> {
    let value = resource_id.trim();
    let rest = value.strip_prefix("//compute.googleapis.com/projects/")?;
    let parts: Vec<&str> = rest.split('/').collect();
    let project = *parts.first()?;
    if !is_gcp_project(project) {
        return None;
    }
    let (scope, location, collection, name) = match &parts[1..] {
        ["global", collection, name] => ("global", "global", *collection, *name),
        [kind @ ("zones" | "regions"), location, collection, name] if is_gcp_location(location) => {
            (
                if *kind == "zones" { "zone" } else { "region" },
                *location,
                *collection,
                *name,
            )
        }
        _ => return None,
    };
    if !is_gcp_name(name) {
        return None;
    }
    let target_type = match (scope, collection) {
        ("zone", "instances") => TYPE_INSTANCE,
        ("zone" | "region", "disks") => TYPE_VOLUME,
        ("region" | "global", "addresses") => TYPE_ADDRESS,
        ("global", "images") => TYPE_IMAGE,
        _ => return None,
    };
    Some(Target {
        provider: GCP.to_string(),
        target_type: target_type.to_string(),
        id: name.to_string(),
        location: location.to_string(),
        account: project.to_string(),
        resource_group: None,
        arm_id: None,
        gcp_scope: Some(scope.to_string()),
    })
}

/// The target a cloud resource is changed at, from the id OneUptime holds it by (Node's
/// `readCloudResourceTarget`).
pub fn read_resource_target(
    provider: &str,
    provider_resource_id: &str,
    region: &str,
    account: &str,
) -> Option<Target> {
    match provider {
        AWS => read_aws(provider_resource_id, region, account),
        AZURE => read_azure(provider_resource_id),
        GCP => read_gcp(provider_resource_id),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aws_ids_and_arns_are_read() {
        let bare = read_aws("i-0abc12345def67890", "us-east-1", "123456789012");
        assert_eq!(
            bare.as_ref()
                .map(|t| (t.target_type.as_str(), t.location.as_str())),
            Some((TYPE_INSTANCE, "us-east-1"))
        );
        let arn = read_aws(
            "arn:aws:ec2:eu-west-1:123456789012:instance/i-0abc12345def67890",
            "",
            "",
        );
        assert_eq!(arn.map(|t| t.account), Some("123456789012".to_string()));
        let rds = read_aws("arn:aws:rds:us-east-2:123456789012:db:orders-db", "", "");
        assert_eq!(
            rds.map(|t| (t.target_type, t.id)),
            Some((TYPE_DATABASE.to_string(), "orders-db".to_string()))
        );
        assert!(read_aws("i-xyz", "us-east-1", "").is_none());
        assert!(read_aws("i-0abc12345def67890", "nowhere", "").is_none());
        assert!(read_aws("arn:aws:s3:::bucket", "us-east-1", "").is_none());
    }

    #[test]
    fn azure_arm_ids_are_read_without_case() {
        let id = "/subscriptions/0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0/resourceGroups/web-rg/providers/Microsoft.Compute/virtualMachines/web-01";
        let target = read_azure(id);
        assert_eq!(
            target
                .as_ref()
                .map(|t| (t.target_type.as_str(), t.id.as_str())),
            Some((TYPE_INSTANCE, "web-01"))
        );
        assert_eq!(target.and_then(|t| t.arm_id), Some(id.to_string()));
        let lower = id.to_lowercase();
        assert!(read_azure(&lower).is_some());
        assert!(read_azure(
            "/subscriptions/x/resourceGroups/a/providers/Microsoft.Compute/virtualMachines/b"
        )
        .is_none());
        assert!(read_azure(&format!("{id}/../x")).is_none());
    }

    #[test]
    fn gcp_resource_names_are_read() {
        let target = read_gcp(
            "//compute.googleapis.com/projects/my-project-1/zones/us-central1-a/instances/web-1",
        );
        assert_eq!(
            target.map(|t| (t.target_type, t.location, t.account, t.gcp_scope)),
            Some((
                TYPE_INSTANCE.to_string(),
                "us-central1-a".to_string(),
                "my-project-1".to_string(),
                Some("zone".to_string())
            ))
        );
        assert!(read_gcp(
            "//compute.googleapis.com/projects/my-project-1/regions/us-central1/instances/web-1"
        )
        .is_none());
        assert!(read_gcp(
            "//compute.googleapis.com/projects/P/zones/us-central1-a/instances/web-1"
        )
        .is_none());
        assert!(read_gcp("projects/my-project-1/zones/us-central1-a/instances/web-1").is_none());
    }

    #[test]
    fn stored_targets_round_trip_with_node_keys() {
        let stored = serde_json::json!({
            "provider": "azure",
            "type": "Instance",
            "id": "web-01",
            "location": "",
            "account": "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0",
            "resourceGroup": "web-rg",
            "armId": "/subscriptions/0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0/resourceGroups/web-rg/providers/Microsoft.Compute/virtualMachines/web-01"
        });
        let target: Result<Target, _> = serde_json::from_value(stored.clone());
        assert_eq!(
            target.ok().map(|t| serde_json::to_value(t).ok()),
            Some(Some(stored))
        );
    }
}
