//! `SecurityBlockCloudWaf` model hooks (`SecurityBlockCloudWafService.ts`): the cloud WAFs that
//! enforce a project's blocklist - an AWS WAF web ACL, an Azure Application Gateway or Front Door
//! WAF policy, a Google Cloud Armor security policy - each picked from its cloud connection's
//! inventory and kept by the blocklist's reconcile.
//!
//! - Picked by its inventory row (`cloudResourceId`), the project's own: a WAF OneUptime listed,
//!   of a connection of its cloud whose WAF blocklist setting is on. Everything else - the
//!   connection, the WAF's id, name and region - OneUptime writes from the inventory once the
//!   create is permitted, so a caller never points one at a WAF of another account.
//! - One row a WAF.
//! - Where it reads the client's address may change, to one its kind reads; the reconcile then
//!   writes OneUptime's rule again.
//! - Removed with Remove, which takes OneUptime's rule out of the WAF first: a person's plain
//!   delete is refused, so no WAF keeps blocking the project's addresses after OneUptime stopped
//!   keeping them true.
//!
//! An Azure WAF or Cloud Armor policy is added only once its cloud says the connection may write
//! it (`crate::security_cloud_waf::service::check_access`); a check that cannot tell turns nothing
//! on either.

use super::common::{id_of, object, select, table, text_of, SecurityDataHookDeps};
use super::security_blocklist_jobs::queue_reconcile;
use crate::security_cloud_waf::service::{check_access, CloudWafContext};
use async_trait::async_trait;
use ou_config::EnvSource;
use ou_db_pg::{
    relation_id, CarryForward, CreateBy, DbError, DeleteBy, HookContext, InteractionProps,
    ModelHooks, OnCreate, OnDelete, OnUpdate, PgRow, UpdateBy,
};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_security::log_parsers::js::{js_len, js_prefix, js_trim};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

/// `CloudProvider.AWS`.
pub const AWS: &str = "aws";
/// `CloudProvider.Azure`.
pub const AZURE: &str = "azure";
/// `CloudProvider.GCP`.
pub const GCP: &str = "gcp";

/// What the inventory calls an AWS WAF web ACL (`AWS_WAF_WEB_ACL_RESOURCE_TYPE`).
const AWS_WAF_WEB_ACL_RESOURCE_TYPE: &str = "AWS::WAFv2::WebACL";
/// CloudFront's web ACLs are the commercial partition's, in this region.
const AWS_WAF_CLOUDFRONT_REGION: &str = "us-east-1";
/// What Resource Manager calls an Application Gateway WAF policy.
const AZURE_APPLICATION_GATEWAY_WAF_POLICY_TYPE: &str =
    "Microsoft.Network/ApplicationGatewayWebApplicationFirewallPolicies";
/// What Resource Manager calls a Front Door WAF policy.
const AZURE_FRONT_DOOR_WAF_POLICY_TYPE: &str =
    "Microsoft.Network/FrontDoorWebApplicationFirewallPolicies";
/// What Cloud Asset calls a security policy (`CLOUD_ARMOR_POLICY_ASSET_TYPE`).
const CLOUD_ARMOR_POLICY_ASSET_TYPE: &str = "compute.googleapis.com/SecurityPolicy";
/// A backend security policy (`CloudArmorPolicyType.Backend`).
const CLOUD_ARMOR_BACKEND: &str = "CLOUD_ARMOR";
/// An edge security policy, which reads no user IP.
const CLOUD_ARMOR_EDGE: &str = "CLOUD_ARMOR_EDGE";
/// A network edge security policy, whose rules match packets.
const CLOUD_ARMOR_NETWORK: &str = "CLOUD_ARMOR_NETWORK";
/// The connection's setting that lets it block addresses (`WAF_BLOCKLIST_FIELD_KEY`).
const WAF_BLOCKLIST_FIELD_KEY: &str = "wafBlocklist";
/// Where a WAF reads the client's address unless a person says otherwise
/// (`SECURITY_BLOCK_DEFAULT_CLIENT_ADDRESS`).
const DEFAULT_CLIENT_ADDRESS: &str = "SourceIp";
/// What a new WAF's status is until its first check (`SecurityBlockCloudWafStatus.Checking`).
const STATUS_CHECKING: &str = "Checking";
/// The most WAFs the project's list reads (`findForProject`).
const WAFS_READ: u32 = 500;
/// A WAF's inventory row, under its id column and its relation.
const RESOURCE_KEYS: [&str; 2] = ["cloudResourceId", "cloudResource"];
/// A WAF's connection, under its id column and its relation.
const CONNECTION_KEYS: [&str; 2] = ["cloudConnectionId", "cloudConnection"];

/// Why a write is refused, in the words a person reads (`SECURITY_BLOCK_CLOUD_WAF_MESSAGES`).
pub mod messages {
    /// A create that names no WAF.
    pub const PICK_WEB_ACL: &str = "Pick the web ACL to enforce your blocklist in.";
    /// A create that names something that is no WAF OneUptime enforces in.
    pub const NOT_A_WEB_ACL: &str = "That resource is not a WAF OneUptime enforces your blocklist in. Pick an AWS WAF web ACL, an Azure WAF policy or a Cloud Armor security policy from the list.";
    /// A web ACL found before its role could list it.
    pub fn not_listed(name: &str) -> String {
        format!("OneUptime has not listed web ACL {name} yet. Run its connection's setup command again so its role may list web ACLs, and try again after the next read.")
    }
    /// A WAF whose connection is gone, or of another cloud.
    pub const NO_CONNECTION: &str =
        "That WAF's cloud connection is gone. Pick a WAF of a connected account.";
    /// An AWS connection that may not block addresses.
    pub fn turn_on_blocking(connection: &str) -> String {
        format!("Turn on Block addresses in AWS WAF for the connection {connection} first, and run its setup command again: it grants the IP sets this needs.")
    }
    /// An Azure or Google Cloud connection that may not block addresses.
    pub fn turn_on_policy_blocking(connection: &str, setting: &str) -> String {
        format!("Turn on {setting} for the connection {connection} first: a Project Owner or Project Admin can, under More fields when they edit it.")
    }
    /// A WAF picked already.
    pub fn already_enforcing(name: &str) -> String {
        format!("{name} already enforces your blocklist.")
    }
    /// A person's plain delete.
    pub const REMOVE_WITH_REMOVE: &str =
        "Remove a WAF with Remove: OneUptime takes its rules out of it first.";
    /// A network edge security policy (`CLOUD_WAF_REASONS.networkPolicy`).
    pub fn network_policy(name: &str) -> String {
        format!("{name} is a network edge security policy, whose rules match packets rather than requests, so OneUptime does not keep the blocklist in it. Pick a backend or edge security policy.")
    }
    /// A client address the WAF cannot read.
    pub fn client_address(name: &str) -> String {
        format!("{name} cannot read the client's address there. Pick one of the addresses the list offers for it.")
    }
    /// Missing permission on an Azure WAF or Cloud Armor policy (`SECURITY_BLOCK_CLOUD_WAF_MESSAGES.noAccess`).
    pub fn no_access(name: &str, permission: &str) -> String {
        format!("The connection may not write {name} yet: it has no {permission} there. Run the lines the Add WAF dialog shows for it in your cloud's shell, then add it again.")
    }
}

fn bad_data(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

/// The kinds of cloud WAF the blocklist is enforced in (`SecurityBlockCloudWafKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WafKind {
    /// An AWS WAF web ACL.
    AwsWebAcl,
    /// An Azure Application Gateway WAF policy.
    AzureApplicationGateway,
    /// An Azure Front Door WAF policy.
    AzureFrontDoor,
    /// A Google Cloud Armor security policy.
    CloudArmor,
}

impl WafKind {
    /// Wire enum value (`SecurityBlockCloudWafKind`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AwsWebAcl => "awsWebAcl",
            Self::AzureApplicationGateway => "azureApplicationGateway",
            Self::AzureFrontDoor => "azureFrontDoor",
            Self::CloudArmor => "cloudArmor",
        }
    }
}

/// `getSecurityBlockCloudWafClientAddresses`: the client addresses a WAF of a kind reads, the
/// default first; a Cloud Armor policy's depend on its type (an edge policy reads no user IP, a
/// network edge policy none).
pub fn client_addresses(
    kind: Option<WafKind>,
    cloud_armor_policy_type: Option<&str>,
) -> &'static [&'static str] {
    match kind {
        Some(WafKind::AwsWebAcl) => &[
            "SourceIp",
            "XForwardedFor",
            "CfConnectingIp",
            "TrueClientIp",
        ],
        Some(WafKind::AzureApplicationGateway) => &["SourceIp"],
        Some(WafKind::AzureFrontDoor) => &["SourceIp", "ForwardedClient"],
        Some(WafKind::CloudArmor) => match cloud_armor_policy_type {
            Some(CLOUD_ARMOR_EDGE) => &["SourceIp"],
            Some(CLOUD_ARMOR_NETWORK) => &[],
            _ => &["SourceIp", "UserIp"],
        },
        None => &[DEFAULT_CLIENT_ADDRESS],
    }
}

/// `canSecurityBlockCloudWafReadClientAddress`: anything but text is no address a WAF reads.
pub fn can_read_client_address(
    kind: Option<WafKind>,
    cloud_armor_policy_type: Option<&str>,
    client_address: Option<&Value>,
) -> bool {
    client_address
        .and_then(Value::as_str)
        .is_some_and(|address| client_addresses(kind, cloud_armor_policy_type).contains(&address))
}

/// Whether every character of `text` is one of JavaScript's `\w` (ASCII letters, digits, `_`) or
/// of `more`.
fn is_word(text: &str, more: &[char]) -> bool {
    text.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || more.contains(&c))
}

/// `/^[a-z]{2}(?:-[a-z]+)+-\d{1,2}$/`: an AWS Region.
fn is_aws_region(region: &str) -> bool {
    let parts: Vec<&str> = region.split('-').collect();
    let lower = |part: &&str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_lowercase());
    match parts.as_slice() {
        [first, middle @ .., last] if !middle.is_empty() => {
            first.len() == 2
                && lower(first)
                && middle.iter().all(lower)
                && (1..=2).contains(&last.len())
                && last.bytes().all(|b| b.is_ascii_digit())
        }
        _ => false,
    }
}

/// `/^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/`: an AWS WAF id.
fn is_aws_waf_id(id: &str) -> bool {
    let parts: Vec<&str> = id.split('-').collect();
    parts.len() == 5
        && parts.iter().zip([8, 4, 4, 4, 12]).all(|(part, length)| {
            part.len() == length
                && part
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
}

/// `parseAwsWafArn`, the type of resource it names when it names one:
/// `arn:<partition>:wafv2:<region>:<account>:<regional|global>/<type>/<name>/<id>`.
fn aws_waf_arn_resource_type(value: Option<&str>) -> Option<String> {
    let value = value?;
    if js_len(value) > 2048 {
        return None;
    }
    let parts: Vec<&str> = js_trim(value).split(':').collect();
    let [arn, partition, service, region, account, resource] = parts.as_slice() else {
        return None;
    };
    let path: Vec<&str> = resource.split('/').collect();
    let [scope, resource_type, name, id] = path.as_slice() else {
        return None;
    };
    let is_arn = *arn == "arn"
        && *service == "wafv2"
        && partition.starts_with("aws")
        && is_aws_region(region)
        && account.len() == 12
        && account.bytes().all(|b| b.is_ascii_digit())
        && (*scope == "regional" || *scope == "global")
        && !resource_type.is_empty()
        && (1..=128).contains(&name.len())
        && is_word(name, &['-'])
        && is_aws_waf_id(id);
    is_arn.then(|| (*resource_type).to_string())
}

/// `buildAwsWafWebAclArn`: a web ACL's ARN, from what the inventory keeps of it (its Name, Id
/// and Scope, its Region and account) - none when it lacks any of them, or names a scope AWS WAF
/// has not.
fn build_aws_waf_web_acl_arn(
    region: Option<&str>,
    account_id: Option<&str>,
    scope: Option<&Value>,
    name: &str,
    id: Option<&Value>,
) -> Option<String> {
    let region = js_trim(region.unwrap_or_default()).to_lowercase();
    let global = match scope.and_then(Value::as_str) {
        Some("REGIONAL") => false,
        Some("CLOUDFRONT") => true,
        _ => return None,
    };
    if global && region != AWS_WAF_CLOUDFRONT_REGION {
        return None;
    }
    let partition = if region.starts_with("cn-") {
        "aws-cn"
    } else if region.starts_with("us-gov-") {
        "aws-us-gov"
    } else {
        "aws"
    };
    let arn = format!(
        "arn:{partition}:wafv2:{region}:{}:{}/webacl/{}/{}",
        js_trim(account_id.unwrap_or_default()),
        if global { "global" } else { "regional" },
        js_trim(name),
        id.and_then(Value::as_str).map(js_trim).unwrap_or_default(),
    );
    (aws_waf_arn_resource_type(Some(&arn)).as_deref() == Some("webacl"))
        .then(|| js_trim(&arn).to_string())
}

/// An Azure WAF policy, as its resource id names it (`AzureWafPolicyRef`).
struct AzurePolicy {
    id: String,
    name: String,
    kind: WafKind,
}

/// `getAzureWafPolicyKind`: the kind of a resource type, whatever case it is spelled in.
fn azure_waf_policy_kind(resource_type: Option<&str>) -> Option<WafKind> {
    let wanted = js_trim(resource_type.unwrap_or_default()).to_lowercase();
    if wanted == AZURE_APPLICATION_GATEWAY_WAF_POLICY_TYPE.to_lowercase() {
        Some(WafKind::AzureApplicationGateway)
    } else if wanted == AZURE_FRONT_DOOR_WAF_POLICY_TYPE.to_lowercase() {
        Some(WafKind::AzureFrontDoor)
    } else {
        None
    }
}

/// `/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i`.
fn is_guid(text: &str) -> bool {
    is_aws_waf_id(&text.to_ascii_lowercase())
}

/// `parseAzureWafPolicyId`: `/subscriptions/<id>/resourceGroups/<group>/providers/
/// Microsoft.Network/<type>/<name>`, its segments in any case, as Resource Graph lowers them.
fn parse_azure_waf_policy_id(value: Option<&str>) -> Option<AzurePolicy> {
    let segments: Vec<&str> = js_trim(value?)
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    let [subscriptions, subscription, groups, group, providers, network, kind, name] =
        segments.as_slice()
    else {
        return None;
    };
    let kind_of = |policy_type: &str| {
        policy_type
            .split('/')
            .nth(1)
            .is_some_and(|word| word.eq_ignore_ascii_case(kind))
    };
    let (kind, policy_type) = if kind_of(AZURE_APPLICATION_GATEWAY_WAF_POLICY_TYPE) {
        (
            WafKind::AzureApplicationGateway,
            AZURE_APPLICATION_GATEWAY_WAF_POLICY_TYPE,
        )
    } else if kind_of(AZURE_FRONT_DOOR_WAF_POLICY_TYPE) {
        (WafKind::AzureFrontDoor, AZURE_FRONT_DOOR_WAF_POLICY_TYPE)
    } else {
        return None;
    };
    let is_policy = subscriptions.to_lowercase() == "subscriptions"
        && groups.to_lowercase() == "resourcegroups"
        && providers.to_lowercase() == "providers"
        && network.to_lowercase() == "microsoft.network"
        && is_guid(subscription)
        && (1..=90).contains(&group.len())
        && is_word(group, &['.', '(', ')', '-'])
        && (1..=128).contains(&name.len())
        && is_word(name, &['.', '-']);
    is_policy.then(|| AzurePolicy {
        id: format!(
            "/subscriptions/{}/resourceGroups/{group}/providers/{policy_type}/{name}",
            subscription.to_lowercase()
        ),
        name: (*name).to_string(),
        kind,
    })
}

/// A Cloud Armor security policy, as its name names it (`CloudArmorPolicyRef`).
struct CloudArmorPolicy {
    id: String,
    region: Option<String>,
    name: String,
}

/// `/^[a-z][a-z0-9-]{4,28}[a-z0-9]$/`: a Google Cloud project's id.
fn is_gcp_project(project: &str) -> bool {
    let bytes = project.as_bytes();
    (6..=30).contains(&bytes.len())
        && bytes.first().is_some_and(u8::is_ascii_lowercase)
        && bytes
            .last()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// `/^[a-z](?:[-a-z0-9]{0,61}[a-z0-9])?$/`: a Compute resource's name.
fn is_gcp_resource_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    (1..=63).contains(&bytes.len())
        && bytes.first().is_some_and(u8::is_ascii_lowercase)
        && bytes
            .last()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// `/^[a-z]+(?:-[a-z0-9]+)+$/`: a Google Cloud region.
fn is_gcp_region(region: &str) -> bool {
    let parts: Vec<&str> = region.split('-').collect();
    parts.len() >= 2
        && parts[0].bytes().all(|b| b.is_ascii_lowercase())
        && !parts[0].is_empty()
        && parts[1..].iter().all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

/// `parseCloudArmorPolicyId`: a policy's name, from the relative name a row keeps
/// (`projects/p/global/securityPolicies/n`, `.../regions/r/securityPolicies/n`), its selfLink, or
/// Cloud Asset's full name.
fn parse_cloud_armor_policy_id(value: Option<&str>) -> Option<CloudArmorPolicy> {
    let text = js_trim(value?);
    let start = text.find("projects/")?;
    let segments: Vec<&str> = text[start..]
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    let (project, region, name) = match segments.as_slice() {
        ["projects", project, "global", "securityPolicies", name] => (*project, None, *name),
        ["projects", project, "regions", region, "securityPolicies", name] => {
            (*project, Some(*region), *name)
        }
        _ => return None,
    };
    let is_policy =
        is_gcp_project(project) && is_gcp_resource_name(name) && region.is_none_or(is_gcp_region);
    is_policy.then(|| CloudArmorPolicy {
        id: match region {
            Some(region) => format!("projects/{project}/regions/{region}/securityPolicies/{name}"),
            None => format!("projects/{project}/global/securityPolicies/{name}"),
        },
        region: region.map(str::to_string),
        name: name.to_string(),
    })
}

/// `getSecurityBlockCloudWafKind`: a row's kind, from its cloud and the id it keeps; none for one
/// OneUptime cannot read.
pub fn waf_kind(cloud_provider: Option<&str>, waf_id: Option<&str>) -> Option<WafKind> {
    match cloud_provider {
        Some(AWS) => aws_waf_arn_resource_type(waf_id).map(|_| WafKind::AwsWebAcl),
        Some(AZURE) => parse_azure_waf_policy_id(waf_id).map(|policy| policy.kind),
        Some(GCP) => parse_cloud_armor_policy_id(waf_id).map(|_| WafKind::CloudArmor),
        _ => None,
    }
}

/// `readCloudArmorRuleDetails(...)?.policyType`: the type of policy a Cloud Armor row's rule
/// details recorded - a backend policy's when they name none - or none when they are not a
/// Cloud Armor policy's.
fn cloud_armor_policy_type(rule_details: Option<&Value>) -> Option<String> {
    let details = rule_details.and_then(Value::as_object)?;
    let mode = details.get("mode").and_then(Value::as_str).map(js_trim);
    if !matches!(mode, Some("addressGroups" | "rules")) {
        return None;
    }
    let policy_type = details
        .get("policyType")
        .and_then(Value::as_str)
        .map(js_trim)
        .filter(|policy_type| !policy_type.is_empty())
        .unwrap_or(CLOUD_ARMOR_BACKEND);
    Some(policy_type.to_string())
}

/// What a create resolved from the inventory, written once it is permitted (`ResolvedWebAcl`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedWaf {
    /// The connection OneUptime writes the WAF through.
    pub cloud_connection_id: String,
    /// Its cloud.
    pub cloud_provider: &'static str,
    /// The WAF's id in its cloud: an ARN, a resource id, a policy's relative name.
    pub waf_id: String,
    /// Its name, at most 100 characters.
    pub name: String,
    /// Where it is.
    pub region: String,
    /// What it is.
    pub kind: WafKind,
    /// A Cloud Armor policy's type.
    pub cloud_armor_policy_type: Option<String>,
}

/// Why an inventory row cannot be used as a Cloud WAF (`readInventoryWaf`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InventoryWafError {
    /// Cloud Armor network edge policy (carries policy name for localized `refusalReason`).
    NetworkPolicy {
        /// Policy name.
        name: String,
        /// Rendered English refusal message.
        message: String,
    },
    /// Any other refusal message.
    Other(String),
}

impl From<InventoryWafError> for DbError {
    fn from(value: InventoryWafError) -> Self {
        value.into_db_error()
    }
}

impl InventoryWafError {
    /// Converts into `DbError::BadData`.
    pub fn into_db_error(self) -> DbError {
        match self {
            Self::NetworkPolicy { message, .. } | Self::Other(message) => bad_data(message),
        }
    }
}

/// `readInventoryWaf`: a row of the inventory as the WAF it is - an AWS WAF web ACL (its ARN
/// built from what the inventory listed), an Application Gateway or Front Door WAF policy (its
/// resource id), a Cloud Armor backend or edge security policy (its project, place and name) -
/// or why it is not one OneUptime enforces the blocklist in. `cloud_connection_id` is left empty.
pub fn read_inventory_waf(resource: &PgRow) -> Result<ResolvedWaf, InventoryWafError> {
    let properties = resource.get("cloudProperties").and_then(Value::as_object);
    let property = |key: &str| properties.and_then(|properties| properties.get(key));
    let resource_name = text_of(resource, "name").unwrap_or_default();
    let provider = text_of(resource, "cloudProvider");
    let resource_type = text_of(resource, "cloudResourceType");
    let region = js_trim(text_of(resource, "cloudRegion").unwrap_or_default()).to_lowercase();
    let provider_id = text_of(resource, "providerResourceId");
    let unresolved =
        |cloud_provider, waf_id: String, name: &str, region: String, kind| ResolvedWaf {
            cloud_connection_id: String::new(),
            cloud_provider,
            waf_id,
            name: js_prefix(name, 100).to_string(),
            region,
            kind,
            cloud_armor_policy_type: None,
        };
    if provider == Some(AWS) && resource_type == Some(AWS_WAF_WEB_ACL_RESOURCE_TYPE) {
        let name = js_trim(
            property("Name")
                .and_then(Value::as_str)
                .unwrap_or(resource_name),
        );
        let waf_id = build_aws_waf_web_acl_arn(
            text_of(resource, "cloudRegion"),
            text_of(resource, "cloudAccountId"),
            property("Scope"),
            name,
            property("Id"),
        )
        .ok_or_else(|| {
            InventoryWafError::Other(messages::not_listed(if name.is_empty() {
                resource_name
            } else {
                name
            }))
        })?;
        return Ok(unresolved(AWS, waf_id, name, region, WafKind::AwsWebAcl));
    }
    if provider == Some(AZURE) && azure_waf_policy_kind(resource_type).is_some() {
        let policy = parse_azure_waf_policy_id(provider_id)
            .ok_or_else(|| InventoryWafError::Other(messages::NOT_A_WEB_ACL.to_string()))?;
        let name = if resource_name.is_empty() {
            policy.name.as_str()
        } else {
            resource_name
        };
        return Ok(unresolved(
            AZURE,
            policy.id.clone(),
            name,
            region,
            policy.kind,
        ));
    }
    if provider == Some(GCP)
        && resource_type
            .is_some_and(|kind| kind.to_lowercase() == CLOUD_ARMOR_POLICY_ASSET_TYPE.to_lowercase())
    {
        let policy = parse_cloud_armor_policy_id(provider_id);
        let policy_type = property("type")
            .and_then(Value::as_str)
            .unwrap_or(CLOUD_ARMOR_BACKEND)
            .to_string();
        let policy =
            policy.ok_or_else(|| InventoryWafError::Other(messages::NOT_A_WEB_ACL.to_string()))?;
        let name = if resource_name.is_empty() {
            policy.name.as_str()
        } else {
            resource_name
        };
        if policy_type == CLOUD_ARMOR_NETWORK {
            return Err(InventoryWafError::NetworkPolicy {
                name: name.to_string(),
                message: messages::network_policy(name),
            });
        }
        let region = policy
            .region
            .clone()
            .unwrap_or_else(|| "global".to_string());
        let mut waf = unresolved(GCP, policy.id.clone(), name, region, WafKind::CloudArmor);
        waf.cloud_armor_policy_type = Some(policy_type);
        return Ok(waf);
    }
    Err(InventoryWafError::Other(
        messages::NOT_A_WEB_ACL.to_string(),
    ))
}

/// `getWafBlocklistSettingTitle`: the connection's setting that lets it block addresses, as its
/// cloud's form names it.
fn waf_blocklist_setting_title(cloud_provider: &str) -> &'static str {
    match cloud_provider {
        AWS => "Block addresses in AWS WAF",
        AZURE => "Block addresses in Azure WAF",
        GCP => "Block addresses in Cloud Armor",
        _ => "Block addresses",
    }
}

/// `isCloudConnectionWafBlocklistOn`: either way of turning it on, `rule` or `code`.
fn is_waf_blocklist_on(value: Option<&Value>) -> bool {
    matches!(value.and_then(Value::as_str), Some("rule" | "code"))
}

/// `resolveWebAcl`: a WAF of the project's inventory, as a row of this table names it - one
/// OneUptime listed, not archived, of a connection of its cloud that may block addresses, not
/// picked yet - read as OneUptime; or why it cannot be picked.
pub async fn resolve_waf(
    ctx: &HookContext<'_>,
    project_id: &str,
    cloud_resource_id: &str,
) -> Result<ResolvedWaf, DbError> {
    let root = InteractionProps::root();
    let resource = ctx
        .service
        .find_by(
            table("CloudResource")?,
            object([
                ("_id", json!(cloud_resource_id)),
                ("projectId", json!(project_id)),
            ]),
            Some(&select(&[
                "_id",
                "name",
                "cloudProvider",
                "cloudResourceType",
                "cloudRegion",
                "cloudAccountId",
                "cloudProperties",
                "providerResourceId",
                "cloudConnectionId",
                "isArchived",
            ])),
            None,
            0,
            1,
            &root,
            false,
        )
        .await?
        .rows
        .into_iter()
        .next()
        .filter(|resource| resource.get("isArchived") != Some(&Value::Bool(true)))
        .ok_or_else(|| bad_data(messages::NOT_A_WEB_ACL))?;
    let mut waf = read_inventory_waf(&resource).map_err(InventoryWafError::into_db_error)?;
    let connection = match id_of(&resource, "cloudConnectionId") {
        Some(connection_id) => ctx
            .service
            .find_by(
                table("CloudConnection")?,
                object([
                    ("_id", json!(connection_id)),
                    ("projectId", json!(project_id)),
                ]),
                Some(&select(&["_id", "name", "provider", "config"])),
                None,
                0,
                1,
                &root,
                false,
            )
            .await?
            .rows
            .into_iter()
            .next(),
        None => None,
    };
    let connection = connection
        .filter(|connection| text_of(connection, "provider") == Some(waf.cloud_provider))
        .ok_or_else(|| bad_data(messages::NO_CONNECTION))?;
    let connection_name = text_of(&connection, "name").unwrap_or_default();
    let config = connection.get("config").and_then(Value::as_object);
    if !is_waf_blocklist_on(config.and_then(|config| config.get(WAF_BLOCKLIST_FIELD_KEY))) {
        return Err(bad_data(if waf.cloud_provider == AWS {
            messages::turn_on_blocking(connection_name)
        } else {
            messages::turn_on_policy_blocking(
                connection_name,
                waf_blocklist_setting_title(waf.cloud_provider),
            )
        }));
    }
    // One row a WAF: an id Azure lowers in one listing and not another is the same policy.
    let picked = ctx
        .service
        .find_by(
            ctx.table,
            object([("projectId", json!(project_id))]),
            Some(&select(&["_id", "wafId"])),
            None,
            0,
            WAFS_READ,
            &root,
            false,
        )
        .await?;
    if picked.rows.iter().any(|row| {
        text_of(row, "wafId").unwrap_or_default().to_lowercase() == waf.waf_id.to_lowercase()
    }) {
        return Err(bad_data(messages::already_enforcing(&waf.name)));
    }
    waf.cloud_connection_id = id_of(&connection, "_id").unwrap_or_default();
    Ok(waf)
}

/// Model hooks for `SecurityBlockCloudWaf` (`SecurityBlockCloudWafService`).
#[derive(Debug, Clone)]
pub struct SecurityBlockCloudWafHooks {
    deps: SecurityDataHookDeps,
}

impl SecurityBlockCloudWafHooks {
    /// The hooks, queuing the blocklist's reconciles through `deps`.
    pub fn new(deps: SecurityDataHookDeps) -> Self {
        Self { deps }
    }

    async fn queue_reconcile(&self, project_id: &str) {
        queue_reconcile(
            self.deps.postgres.as_ref(),
            self.deps.cache.as_deref(),
            project_id,
        )
        .await;
    }
}

#[async_trait]
impl ModelHooks for SecurityBlockCloudWafHooks {
    /// The WAF a create picks, read from the project's inventory as OneUptime, where it reads
    /// the client's address one its kind reads. The reference check has held the row to the
    /// caller's project already.
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let project_id =
            id_of(&create_by.data, "projectId").or_else(|| create_by.props.normalized_tenant_id());
        let cloud_resource_id =
            relation_id::read_consistent(&create_by.data, &RESOURCE_KEYS, "Cloud Resource")?;
        let (Some(project_id), Some(cloud_resource_id)) = (project_id, cloud_resource_id) else {
            return Err(bad_data(messages::PICK_WEB_ACL));
        };
        let waf = resolve_waf(&ctx, &project_id, &cloud_resource_id).await?;
        let data = &mut create_by.data;
        if !data.get("clientAddress").is_some_and(is_truthy) {
            data.insert("clientAddress".to_string(), json!(DEFAULT_CLIENT_ADDRESS));
        }
        if !can_read_client_address(
            Some(waf.kind),
            waf.cloud_armor_policy_type.as_deref(),
            data.get("clientAddress"),
        ) {
            return Err(bad_data(messages::client_address(&waf.name)));
        }
        // An Azure WAF or Cloud Armor policy is added only once its cloud says the connection
        // may write it (#10348, #10349): asked of the cloud, writing nothing.
        if waf.cloud_provider != AWS {
            let pool = self.deps.postgres.as_ref().ok_or_else(|| {
                bad_data(
                    "OneUptime could not ask your cloud what the connection may do, so it turned nothing on: database is unavailable. Try again in a minute.",
                )
            })?;
            let project_uuid =
                Uuid::parse_str(&project_id).map_err(|_| bad_data(messages::PICK_WEB_ACL))?;
            let resource_uuid = Uuid::parse_str(&cloud_resource_id)
                .map_err(|_| bad_data(messages::PICK_WEB_ACL))?;
            let clouds = match &self.deps.clouds {
                Some(c) => Arc::clone(c),
                None => {
                    let env = Arc::new(EnvSource::from_process_env().unwrap_or_default());
                    let clouds = Clouds::new(env, self.deps.cache.clone()).map_err(|err| {
                        bad_data(format!(
                            "OneUptime could not ask your cloud what the connection may do, so it turned nothing on: {err} Try again in a minute."
                        ))
                    })?;
                    Arc::new(clouds)
                }
            };
            let access_ctx = CloudWafContext {
                pool,
                cache: self.deps.cache.as_deref(),
                lock_cache: None,
                clouds,
                encryption_secret: &self.deps.encryption_secret,
                previous_encryption_secret: self.deps.previous_encryption_secret.as_deref(),
            };
            let access = check_access(&access_ctx, project_uuid, resource_uuid)
                .await
                .map_err(|err| bad_data(err.message()))?;
            if let Some(missing) = access.checks.iter().find(|c| !c.is_granted) {
                return Err(bad_data(messages::no_access(
                    &waf.name,
                    &missing.permission,
                )));
            }
        }
        relation_id::stamp(data, &RESOURCE_KEYS, Some(&cloud_resource_id));
        data.entry("projectId".to_string())
            .or_insert_with(|| json!(project_id));
        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(waf),
        ))
    }

    /// What OneUptime writes of the WAF from the inventory, once the caller's create has passed
    /// every check: never held against their column permissions, never theirs to name.
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let Some(waf) = on_create.carry_forward.take::<ResolvedWaf>() else {
            return Ok(());
        };
        let data = &mut on_create.create_by.data;
        relation_id::stamp(data, &CONNECTION_KEYS, Some(&waf.cloud_connection_id));
        data.insert("cloudProvider".to_string(), json!(waf.cloud_provider));
        data.insert("wafId".to_string(), json!(waf.waf_id));
        data.insert("name".to_string(), json!(waf.name));
        data.insert("region".to_string(), json!(waf.region));
        data.insert("status".to_string(), json!(STATUS_CHECKING));
        Ok(())
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(project_id) =
            id_of(&created, "projectId").or_else(|| id_of(&on_create.create_by.data, "projectId"))
        {
            self.queue_reconcile(&project_id).await;
        }
        Ok(created)
    }

    /// Where a WAF reads the client's address may change, to one its kind reads.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if !update_by.data.contains_key("clientAddress") {
            return Ok(OnUpdate::new(update_by));
        }
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                &mut update_by,
                &select(&["_id", "name", "cloudProvider", "wafId", "ruleDetails"]),
            )
            .await?;
        let client_address = update_by.data.get("clientAddress");
        for row in &rows {
            let kind = waf_kind(text_of(row, "cloudProvider"), text_of(row, "wafId"));
            let policy_type = cloud_armor_policy_type(row.get("ruleDetails"));
            if !can_read_client_address(kind, policy_type.as_deref(), client_address) {
                let name = text_of(row, "name")
                    .filter(|name| !name.is_empty())
                    .unwrap_or("This WAF");
                return Err(bad_data(messages::client_address(name)));
            }
        }
        Ok(OnUpdate::new(update_by))
    }

    /// Where it reads the client's address changed: OneUptime's rule is written again.
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        _on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(first) = updated_ids.first() else {
            return Ok(());
        };
        let row = ctx
            .service
            .find_one_by_id(
                ctx.table,
                *first,
                Some(&select(&["_id", "projectId"])),
                &InteractionProps::root(),
            )
            .await?;
        if let Some(project_id) = row.as_ref().and_then(|row| id_of(row, "projectId")) {
            self.queue_reconcile(&project_id).await;
        }
        Ok(())
    }

    /// Removed with Remove alone, which takes OneUptime's rule out of the WAF first; a project's
    /// or a connection's deletion removes them with it, in the database.
    async fn on_before_delete(
        &self,
        _ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if !delete_by.props.is_root {
            return Err(bad_data(messages::REMOVE_WITH_REMOVE));
        }
        Ok(OnDelete::new(delete_by))
    }
}

/// JavaScript's truth of a value: neither absent, `null`, `false`, `0` nor empty text.
fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => false,
        Value::String(text) => !text.is_empty(),
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACL: &str = "a1b2c3d4-0000-4000-8000-000000000001";

    #[test]
    fn a_web_acl_s_arn_is_built_from_what_the_inventory_listed() {
        let arn = |region: &str, scope: Value, name: &str, id: Value| {
            build_aws_waf_web_acl_arn(
                Some(region),
                Some(" 111111111111 "),
                Some(&scope),
                name,
                Some(&id),
            )
        };
        assert_eq!(
            arn(" US-East-2 ", json!("REGIONAL"), " prod-alb ", json!(ACL)).as_deref(),
            Some("arn:aws:wafv2:us-east-2:111111111111:regional/webacl/prod-alb/a1b2c3d4-0000-4000-8000-000000000001")
        );
        assert_eq!(
            arn("us-east-1", json!("CLOUDFRONT"), "edge", json!(ACL)).as_deref(),
            Some("arn:aws:wafv2:us-east-1:111111111111:global/webacl/edge/a1b2c3d4-0000-4000-8000-000000000001")
        );
        assert!(arn("cn-north-1", json!("REGIONAL"), "cn", json!(ACL))
            .is_some_and(|arn| arn.starts_with("arn:aws-cn:wafv2:cn-north-1:")));
        assert!(arn("us-gov-west-1", json!("REGIONAL"), "gov", json!(ACL))
            .is_some_and(|arn| arn.starts_with("arn:aws-us-gov:")));
        // CloudFront's web ACLs are in us-east-1 alone; a scope AWS WAF has not, an id or a name
        // that is not one, names none.
        assert_eq!(
            arn("eu-west-1", json!("CLOUDFRONT"), "edge", json!(ACL)),
            None
        );
        assert_eq!(arn("us-east-1", json!("GLOBAL"), "edge", json!(ACL)), None);
        assert_eq!(arn("us-east-1", json!("REGIONAL"), "edge", json!("")), None);
        assert_eq!(
            arn(
                "us-east-1",
                json!("REGIONAL"),
                "edge",
                json!(ACL.to_uppercase())
            ),
            None
        );
        assert_eq!(
            arn("us-east-1", json!("REGIONAL"), "prod alb", json!(ACL)),
            None
        );
        assert_eq!(arn("useast1", json!("REGIONAL"), "edge", json!(ACL)), None);
        assert_eq!(
            aws_waf_arn_resource_type(Some(
                "arn:aws:wafv2:us-east-1:111111111111:regional/ipset/oneuptime/a1b2c3d4-0000-4000-8000-000000000001"
            ))
            .as_deref(),
            Some("ipset")
        );
        assert_eq!(
            aws_waf_arn_resource_type(Some("arn:aws:wafv2:us-east-1:1111:regional/webacl/a/b")),
            None
        );
    }

    #[test]
    fn an_azure_policy_is_named_by_its_resource_id_in_any_case() {
        let policy = parse_azure_waf_policy_id(Some(
            " /SUBSCRIPTIONS/0F3A8B2C-1D4E-4F5A-9B6C-7D8E9F0A1B2C/resourcegroups/Edge.RG(1)/providers/MICROSOFT.NETWORK/applicationgatewaywebapplicationfirewallpolicies/prod-waf ",
        ));
        assert_eq!(
            policy.as_ref().map(|policy| (policy.id.as_str(), policy.name.as_str(), policy.kind)),
            Some((
                "/subscriptions/0f3a8b2c-1d4e-4f5a-9b6c-7d8e9f0a1b2c/resourceGroups/Edge.RG(1)/providers/Microsoft.Network/ApplicationGatewayWebApplicationFirewallPolicies/prod-waf",
                "prod-waf",
                WafKind::AzureApplicationGateway
            ))
        );
        for not_one in [
            "/subscriptions/not-a-guid/resourceGroups/rg/providers/Microsoft.Network/FrontDoorWebApplicationFirewallPolicies/p",
            "/subscriptions/0f3a8b2c-1d4e-4f5a-9b6c-7d8e9f0a1b2c/resourceGroups/rg/providers/Microsoft.Network/networkSecurityGroups/p",
            "/subscriptions/0f3a8b2c-1d4e-4f5a-9b6c-7d8e9f0a1b2c/resourceGroups/rg/providers/Microsoft.Network/FrontDoorWebApplicationFirewallPolicies/a b",
        ] {
            assert!(parse_azure_waf_policy_id(Some(not_one)).is_none(), "{not_one}");
        }
        assert_eq!(
            azure_waf_policy_kind(Some(
                " microsoft.network/frontdoorwebapplicationfirewallpolicies "
            )),
            Some(WafKind::AzureFrontDoor)
        );
        assert_eq!(
            azure_waf_policy_kind(Some("Microsoft.Network/applicationGateways")),
            None
        );
    }

    #[test]
    fn a_cloud_armor_policy_is_named_by_its_name_self_link_or_asset_name() {
        let named = |value: &str| {
            parse_cloud_armor_policy_id(Some(value))
                .map(|policy| (policy.id, policy.region, policy.name))
        };
        assert_eq!(
            named("https://www.googleapis.com/compute/v1/projects/acme-prod/regions/us-central1/securityPolicies/api-lb"),
            Some((
                "projects/acme-prod/regions/us-central1/securityPolicies/api-lb".to_string(),
                Some("us-central1".to_string()),
                "api-lb".to_string()
            ))
        );
        assert_eq!(
            named("//compute.googleapis.com/projects/acme-prod/global/securityPolicies/edge")
                .map(|named| named.0),
            Some("projects/acme-prod/global/securityPolicies/edge".to_string())
        );
        for not_one in [
            "projects/Acme/global/securityPolicies/edge",
            "projects/acme-prod/global/securityPolicies/Edge",
            "projects/acme-prod/zones/us-central1-a/securityPolicies/edge",
            "securityPolicies/edge",
        ] {
            assert_eq!(named(not_one), None, "{not_one}");
        }
    }

    #[test]
    fn a_waf_reads_the_client_s_address_where_its_kind_reads_it() {
        let reads = |kind: Option<WafKind>, policy_type: Option<&str>, address: Value| {
            can_read_client_address(kind, policy_type, Some(&address))
        };
        assert!(reads(
            Some(WafKind::AwsWebAcl),
            None,
            json!("CfConnectingIp")
        ));
        assert!(!reads(Some(WafKind::AwsWebAcl), None, json!("UserIp")));
        assert!(!reads(
            Some(WafKind::AzureApplicationGateway),
            None,
            json!("ForwardedClient")
        ));
        assert!(reads(
            Some(WafKind::AzureFrontDoor),
            None,
            json!("ForwardedClient")
        ));
        assert!(reads(Some(WafKind::CloudArmor), None, json!("UserIp")));
        assert!(!reads(
            Some(WafKind::CloudArmor),
            Some(CLOUD_ARMOR_EDGE),
            json!("UserIp")
        ));
        assert!(!reads(
            Some(WafKind::CloudArmor),
            Some(CLOUD_ARMOR_NETWORK),
            json!("SourceIp")
        ));
        assert!(reads(None, None, json!("SourceIp")));
        assert!(!reads(None, None, Value::Null));
        assert_eq!(
            waf_kind(Some(AZURE), Some("/subscriptions/0f3a8b2c-1d4e-4f5a-9b6c-7d8e9f0a1b2c/resourceGroups/rg/providers/Microsoft.Network/FrontDoorWebApplicationFirewallPolicies/fd")),
            Some(WafKind::AzureFrontDoor)
        );
        assert_eq!(waf_kind(Some(AWS), Some("not-an-arn")), None);
        assert_eq!(waf_kind(Some("oracle"), Some("x")), None);
        // A Cloud Armor row's details say its policy's type, a backend's when they name none.
        assert_eq!(
            cloud_armor_policy_type(Some(
                &json!({ "mode": "rules", "policyType": " CLOUD_ARMOR_EDGE " })
            ))
            .as_deref(),
            Some(CLOUD_ARMOR_EDGE)
        );
        assert_eq!(
            cloud_armor_policy_type(Some(&json!({ "mode": "addressGroups" }))).as_deref(),
            Some(CLOUD_ARMOR_BACKEND)
        );
        assert_eq!(
            cloud_armor_policy_type(Some(&json!({ "policyType": CLOUD_ARMOR_EDGE }))),
            None
        );
    }

    #[test]
    fn an_inventory_row_is_read_as_the_waf_it_is() -> Result<(), DbError> {
        let row = |value: Value| value.as_object().cloned().unwrap_or_default();
        let waf = read_inventory_waf(&row(json!({
            "name": "From the console",
            "cloudProvider": "aws",
            "cloudResourceType": "AWS::WAFv2::WebACL",
            "cloudRegion": "us-east-1",
            "cloudAccountId": "111111111111",
            "cloudProperties": { "Name": "prod-alb", "Id": ACL, "Scope": "REGIONAL" },
        })))?;
        assert_eq!(
            (waf.name.as_str(), waf.kind),
            ("prod-alb", WafKind::AwsWebAcl)
        );
        let edge = read_inventory_waf(&row(json!({
            "name": "",
            "cloudProvider": "gcp",
            "cloudResourceType": "COMPUTE.GOOGLEAPIS.COM/SECURITYPOLICY",
            "cloudProperties": { "type": CLOUD_ARMOR_EDGE },
            "providerResourceId": "projects/acme-prod/global/securityPolicies/edge-cdn",
        })))?;
        assert_eq!(
            (
                edge.name.as_str(),
                edge.region.as_str(),
                edge.cloud_armor_policy_type.as_deref()
            ),
            ("edge-cdn", "global", Some(CLOUD_ARMOR_EDGE))
        );
        assert!(matches!(
            read_inventory_waf(&row(json!({ "name": "db", "cloudProvider": "gcp", "cloudResourceType": "sqladmin.googleapis.com/Instance" }))),
            Err(InventoryWafError::Other(message)) if message == messages::NOT_A_WEB_ACL
        ));
        let long = "w".repeat(120);
        let named = read_inventory_waf(&row(json!({
            "name": long,
            "cloudProvider": "azure",
            "cloudResourceType": AZURE_FRONT_DOOR_WAF_POLICY_TYPE,
            "providerResourceId": "/subscriptions/0f3a8b2c-1d4e-4f5a-9b6c-7d8e9f0a1b2c/resourceGroups/rg/providers/Microsoft.Network/FrontDoorWebApplicationFirewallPolicies/fd",
        })))?;
        assert_eq!(named.name.len(), 100);
        Ok(())
    }
}
