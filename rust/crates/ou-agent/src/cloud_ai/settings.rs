//! What a Cloud AI agent's own settings let it change (Node's `Executors/Cloud/CloudSettings.ts`;
//! the cloud's setup command writes them):
//!
//! - `ONEUPTIME_AI_CLOUD_OPERATIONS`: comma-separated catalog changes. Unset or empty: every
//!   change the catalog has on this cloud. A name that is not one is a warning and is ignored; a
//!   list in which no name is one enables nothing - a list was meant to narrow.
//! - `ONEUPTIME_AI_CLOUD_REQUIRED_TAG`: `key=value`: only resources carrying exactly that tag
//!   (label) are changed. A value that is not `key=value` refuses every change, rather than none.
//! - `ONEUPTIME_AI_AWS_WRITE_ROLE_ARN`: AWS: the role each change assumes. A value that is not a
//!   role ARN refuses every change, rather than falling back to the agent's own credentials.
//! - `ONEUPTIME_AI_GCP_WRITE_SERVICE_ACCOUNT`: Google Cloud: the service account each change runs
//!   as. A value that is not a service account refuses every change.
//! - `ONEUPTIME_AI_AZURE_WRITE_IDENTITY`: Azure: the resource ID of the user-assigned managed
//!   identity each change runs as. A value that is not such an ID refuses every change.
//! - `ONEUPTIME_AI_AZURE_WRITE_PRINCIPAL_ID`: Azure: that identity's object id, a hint only.

use ou_config::EnvSource;
use ou_resource_policy::cloud_catalog::{
    get_cloud_operation, is_cloud_change_operation, is_cloud_operation_available, CloudProvider,
    CLOUD_OPERATIONS,
};
use std::collections::BTreeMap;

pub const RESOURCE_AI_CLOUD_OPERATIONS_ENV: &str = "ONEUPTIME_AI_CLOUD_OPERATIONS";
pub const RESOURCE_AI_CLOUD_REQUIRED_TAG_ENV: &str = "ONEUPTIME_AI_CLOUD_REQUIRED_TAG";
pub const RESOURCE_AI_AWS_WRITE_ROLE_ARN_ENV: &str = "ONEUPTIME_AI_AWS_WRITE_ROLE_ARN";
pub const RESOURCE_AI_GCP_WRITE_SERVICE_ACCOUNT_ENV: &str =
    "ONEUPTIME_AI_GCP_WRITE_SERVICE_ACCOUNT";
pub const RESOURCE_AI_AZURE_WRITE_IDENTITY_ENV: &str = "ONEUPTIME_AI_AZURE_WRITE_IDENTITY";
pub const RESOURCE_AI_AZURE_WRITE_PRINCIPAL_ID_ENV: &str = "ONEUPTIME_AI_AZURE_WRITE_PRINCIPAL_ID";

/// `key=value` (`CloudRequiredTag`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudRequiredTag {
    pub key: String,
    pub value: String,
}

/// An Azure user-assigned managed identity, as its resource ID names it (`AzureWriteIdentity`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AzureWriteIdentity {
    /// The resource ID, as written (trimmed): what its token is asked for by.
    pub resource_id: String,
    /// Lowercased: the subscription it belongs to.
    pub subscription_id: String,
    pub resource_group: String,
    pub name: String,
}

/// The agent's settings for one cloud (`CloudAgentSettings`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudAgentSettings {
    pub provider: CloudProvider,
    /// The changes the agent may make, in catalog order.
    pub enabled_operations: Vec<&'static str>,
    /// `ONEUPTIME_AI_CLOUD_OPERATIONS` narrowed them (false: every change).
    pub operations_limited: bool,
    pub required_tag: Option<CloudRequiredTag>,
    /// Set but unreadable: every change is refused with this.
    pub required_tag_problem: Option<String>,
    pub aws_write_role_arn: Option<String>,
    pub aws_write_role_problem: Option<String>,
    pub gcp_write_service_account: Option<String>,
    pub gcp_write_service_account_problem: Option<String>,
    pub azure_write_identity: Option<AzureWriteIdentity>,
    pub azure_write_identity_problem: Option<String>,
    /// The write identity's object id, lowercased, as its setup command read it.
    pub azure_write_principal_id: Option<String>,
    pub warnings: Vec<String>,
}

/// The first `units` UTF-16 code units, as `slice(0, units)` keeps them.
fn prefix(text: &str, units: usize) -> &str {
    ou_resource_policy::core::utf16_prefix(text, units)
}

fn is_lower_alnum(c: char) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit()
}

/// `[a-z][a-z0-9-]{4,28}[a-z0-9]`: a Google Cloud account or project id.
fn is_gcp_id(text: &str) -> bool {
    let characters: Vec<char> = text.chars().collect();
    (6..=30).contains(&characters.len())
        && characters.first().is_some_and(char::is_ascii_lowercase)
        && characters.last().is_some_and(|c| is_lower_alnum(*c))
        && characters.iter().all(|c| is_lower_alnum(*c) || *c == '-')
}

/// `ROLE_ARN_PATTERN`: `arn:<partition>:iam::<account>:role/<path/name>`.
pub fn is_role_arn(text: &str) -> bool {
    let Some(rest) = text.strip_prefix("arn:") else {
        return false;
    };
    let Some((partition, rest)) = rest.split_once(":iam::") else {
        return false;
    };
    let Some((account, role)) = rest.split_once(":role/") else {
        return false;
    };
    matches!(
        partition,
        "aws" | "aws-cn" | "aws-us-gov" | "aws-iso" | "aws-iso-b"
    ) && account.len() == 12
        && account.bytes().all(|byte| byte.is_ascii_digit())
        && (1..=512).contains(&role.len())
        && role
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+=,.@_/-".contains(c))
}

/// `SERVICE_ACCOUNT_PATTERN`: `<account id>@<project id>.iam.gserviceaccount.com`.
fn is_service_account(text: &str) -> bool {
    let Some((account, domain)) = text.split_once('@') else {
        return false;
    };
    let Some(project) = domain.strip_suffix(".iam.gserviceaccount.com") else {
        return false;
    };
    is_gcp_id(account) && is_gcp_id(project)
}

/// The project a service account's email names (`getServiceAccountProject`).
pub fn get_service_account_project(email: &str) -> String {
    let start = email.find('@').map_or(0, |at| at + 1);
    let end = email.find('.').unwrap_or(0);
    // `slice(start, end)` is empty when the end comes first.
    email
        .get(start..end.max(start))
        .unwrap_or_default()
        .to_string()
}

fn is_guid_any_case(text: &str) -> bool {
    let groups: Vec<&str> = text.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8usize, 4, 4, 4, 12])
            .all(|(group, length)| {
                group.len() == length && group.chars().all(|c| c.is_ascii_hexdigit())
            })
}

/// An object id, lowercased as Azure's tokens name one (`parseAzureObjectId`).
pub fn parse_azure_object_id(value: &str) -> Option<String> {
    is_guid_any_case(value).then(|| value.to_lowercase())
}

/// The ID Azure Resource Manager makes for one, as messages show it.
const USER_ASSIGNED_IDENTITY_ID_EXAMPLE: &str = "/subscriptions/<subscription id>/resourcegroups/oneuptime-ai-agent/providers/microsoft.managedidentity/userassignedidentities/oneuptime-ai-agent-write";

/// A user-assigned identity's resource ID read apart (`parseAzureWriteIdentity`):
/// `/subscriptions/<guid>/resourcegroups/<[\w.()-]{1,90}>/providers/microsoft.managedidentity/
/// userassignedidentities/<[A-Za-z0-9][\w-]{2,127}>`, case-insensitive.
pub fn parse_azure_write_identity(value: &str) -> Option<AzureWriteIdentity> {
    let segments: Vec<&str> = value.split('/').collect();
    let [empty, subscriptions, subscription, groups, group, providers, namespace, kind, name] =
        segments.as_slice()
    else {
        return None;
    };
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let is_group = (1..=90).contains(&group.chars().count())
        && group.chars().all(|c| word(c) || ".()-".contains(c));
    let is_name = (3..=128).contains(&name.chars().count())
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && name.chars().all(|c| word(c) || c == '-');
    let matches = empty.is_empty()
        && subscriptions.eq_ignore_ascii_case("subscriptions")
        && is_guid_any_case(subscription)
        && groups.eq_ignore_ascii_case("resourcegroups")
        && is_group
        && providers.eq_ignore_ascii_case("providers")
        && namespace.eq_ignore_ascii_case("microsoft.managedidentity")
        && kind.eq_ignore_ascii_case("userassignedidentities")
        && is_name;
    matches.then(|| AzureWriteIdentity {
        resource_id: value.to_string(),
        subscription_id: subscription.to_lowercase(),
        resource_group: (*group).to_string(),
        name: (*name).to_string(),
    })
}

/// Why a write identity of another subscription than the one the agent serves changes nothing
/// (no full stop), or `None` for one of its own (`describeAzureWriteIdentityElsewhere`).
pub fn describe_azure_write_identity_elsewhere(
    identity: &AzureWriteIdentity,
    subscription_id: &str,
) -> Option<String> {
    let serves = subscription_id.trim().to_lowercase();
    if serves.is_empty() || identity.subscription_id == serves {
        return None;
    }
    Some(format!(
        "{RESOURCE_AI_AZURE_WRITE_IDENTITY_ENV} names an identity of subscription {}, but the agent serves subscription {serves}, so it changes nothing",
        identity.subscription_id
    ))
}

/// Every change this cloud has, in catalog order (`getCloudChangeNames`).
pub fn get_cloud_change_names(provider: CloudProvider) -> Vec<&'static str> {
    CLOUD_OPERATIONS
        .iter()
        .filter(|operation| {
            is_cloud_change_operation(operation)
                && is_cloud_operation_available(operation, provider)
        })
        .map(|operation| operation.name)
        .collect()
}

fn parse_operations(
    value: &str,
    provider: CloudProvider,
    warnings: &mut Vec<String>,
) -> (Vec<&'static str>, bool) {
    let all = get_cloud_change_names(provider);
    let words: Vec<&str> = value
        .split(',')
        .map(str::trim)
        .filter(|word| !word.is_empty())
        .collect();
    if words.is_empty() {
        return (all, false);
    }
    let mut chosen: Vec<&'static str> = Vec::new();
    for word in words {
        let Some(operation) = get_cloud_operation(&word.to_lowercase()) else {
            warnings.push(format!(
                "{RESOURCE_AI_CLOUD_OPERATIONS_ENV} names \"{}\", which is not a cloud change, so the agent ignores it. The changes are: {}.",
                prefix(word, 64),
                all.join(", ")
            ));
            continue;
        };
        if !is_cloud_change_operation(operation) {
            warnings.push(format!(
                "{RESOURCE_AI_CLOUD_OPERATIONS_ENV} names \"{}\", which is a read: reads are always available and are not listed there, so the agent ignores it.",
                operation.name
            ));
            continue;
        }
        if !is_cloud_operation_available(operation, provider) {
            warnings.push(format!(
                "{RESOURCE_AI_CLOUD_OPERATIONS_ENV} names \"{}\", which {} does not have, so the agent ignores it.",
                operation.name,
                provider.name()
            ));
            continue;
        }
        if !chosen.contains(&operation.name) {
            chosen.push(operation.name);
        }
    }
    if chosen.is_empty() {
        warnings.push(format!(
            "{RESOURCE_AI_CLOUD_OPERATIONS_ENV} names no cloud change this agent knows, so it makes no change at all. List the changes it may make ({}), or leave it empty for all of them.",
            all.join(", ")
        ));
    }
    (
        all.into_iter()
            .filter(|name| chosen.contains(name))
            .collect(),
        true,
    )
}

fn parse_required_tag(value: &str) -> (Option<CloudRequiredTag>, Option<String>) {
    if value.is_empty() {
        return (None, None);
    }
    let split = value.split_once('=');
    let key = split.map_or("", |(key, _)| key.trim());
    if split.is_none()
        || key.is_empty()
        || key.encode_utf16().count() > 128
        || value.encode_utf16().count() > 384
    {
        return (
            None,
            Some(format!(
                "{RESOURCE_AI_CLOUD_REQUIRED_TAG_ENV}=\"{}\" is not a tag written as key=value (such as oneuptime-ai=allow), so the agent changes nothing until it is fixed.",
                prefix(value, 64)
            )),
        );
    }
    (
        Some(CloudRequiredTag {
            key: key.to_string(),
            value: split.map_or("", |(_, value)| value.trim()).to_string(),
        }),
        None,
    )
}

fn read_trimmed(env: &EnvSource, name: &str) -> String {
    env.get(name)
        .map(|value| value.trim().to_string())
        .unwrap_or_default()
}

/// The agent's settings for `provider` (`parseCloudAgentSettings`).
pub fn parse_cloud_agent_settings(env: &EnvSource, provider: CloudProvider) -> CloudAgentSettings {
    let mut warnings: Vec<String> = Vec::new();
    let (enabled_operations, operations_limited) = parse_operations(
        &read_trimmed(env, RESOURCE_AI_CLOUD_OPERATIONS_ENV),
        provider,
        &mut warnings,
    );
    let (required_tag, required_tag_problem) =
        parse_required_tag(&read_trimmed(env, RESOURCE_AI_CLOUD_REQUIRED_TAG_ENV));
    if let Some(problem) = &required_tag_problem {
        warnings.push(problem.clone());
    }
    let ignored = |name: &str| {
        format!(
            "{name} is set, but this agent serves {}, so it is ignored.",
            provider.name()
        )
    };

    let mut aws_write_role_arn = None;
    let mut aws_write_role_problem = None;
    let role = read_trimmed(env, RESOURCE_AI_AWS_WRITE_ROLE_ARN_ENV);
    if provider == CloudProvider::Aws && !role.is_empty() {
        if is_role_arn(&role) {
            aws_write_role_arn = Some(role);
        } else {
            let problem = format!(
                "{RESOURCE_AI_AWS_WRITE_ROLE_ARN_ENV}=\"{}\" is not an IAM role ARN (arn:aws:iam::123456789012:role/OneUptimeAiAgentWrite), so the agent changes nothing until it is fixed.",
                prefix(&role, 96)
            );
            warnings.push(problem.clone());
            aws_write_role_problem = Some(problem);
        }
    } else if !role.is_empty() {
        warnings.push(ignored(RESOURCE_AI_AWS_WRITE_ROLE_ARN_ENV));
    }

    let mut gcp_write_service_account = None;
    let mut gcp_write_service_account_problem = None;
    let account = read_trimmed(env, RESOURCE_AI_GCP_WRITE_SERVICE_ACCOUNT_ENV);
    if provider == CloudProvider::Gcp && !account.is_empty() {
        if account.encode_utf16().count() <= 128 && is_service_account(&account) {
            gcp_write_service_account = Some(account);
        } else {
            let problem = format!(
                "{RESOURCE_AI_GCP_WRITE_SERVICE_ACCOUNT_ENV}=\"{}\" is not a service account (oneuptime-ai-agent-write@my-project.iam.gserviceaccount.com), so the agent changes nothing until it is fixed.",
                prefix(&account, 96)
            );
            warnings.push(problem.clone());
            gcp_write_service_account_problem = Some(problem);
        }
    } else if !account.is_empty() {
        warnings.push(ignored(RESOURCE_AI_GCP_WRITE_SERVICE_ACCOUNT_ENV));
    }

    let mut azure_write_identity = None;
    let mut azure_write_identity_problem = None;
    let identity = read_trimmed(env, RESOURCE_AI_AZURE_WRITE_IDENTITY_ENV);
    if provider == CloudProvider::Azure && !identity.is_empty() {
        azure_write_identity = parse_azure_write_identity(&identity);
        if azure_write_identity.is_none() {
            // Shown lowercased, as an Azure ID reads the same either way: the output's redactor
            // reads a camel-cased one as base64.
            let problem = format!(
                "{RESOURCE_AI_AZURE_WRITE_IDENTITY_ENV}=\"{}\" is not the resource ID of a user-assigned managed identity ({USER_ASSIGNED_IDENTITY_ID_EXAMPLE}), so the agent changes nothing until it is fixed.",
                prefix(&identity, 160).to_lowercase()
            );
            warnings.push(problem.clone());
            azure_write_identity_problem = Some(problem);
        }
    } else if !identity.is_empty() {
        warnings.push(ignored(RESOURCE_AI_AZURE_WRITE_IDENTITY_ENV));
    }

    let mut azure_write_principal_id = None;
    let principal = read_trimmed(env, RESOURCE_AI_AZURE_WRITE_PRINCIPAL_ID_ENV);
    if provider == CloudProvider::Azure && !principal.is_empty() {
        match parse_azure_object_id(&principal) {
            None => warnings.push(format!(
                "{RESOURCE_AI_AZURE_WRITE_PRINCIPAL_ID_ENV}=\"{}\" is not an object id (a GUID), so the agent ignores it and learns the write identity's object id from its first token.",
                prefix(&principal, 64).to_lowercase()
            )),
            Some(_) if azure_write_identity.is_none() => warnings.push(format!(
                "{RESOURCE_AI_AZURE_WRITE_PRINCIPAL_ID_ENV} is set, but there is no write identity ({RESOURCE_AI_AZURE_WRITE_IDENTITY_ENV}) for it to be the object id of, so it is ignored."
            )),
            Some(object_id) => azure_write_principal_id = Some(object_id),
        }
    } else if !principal.is_empty() {
        warnings.push(ignored(RESOURCE_AI_AZURE_WRITE_PRINCIPAL_ID_ENV));
    }

    CloudAgentSettings {
        provider,
        enabled_operations,
        operations_limited,
        required_tag,
        required_tag_problem,
        aws_write_role_arn,
        aws_write_role_problem,
        gcp_write_service_account,
        gcp_write_service_account_problem,
        azure_write_identity,
        azure_write_identity_problem,
        azure_write_principal_id,
        warnings,
    }
}

/// `oneuptime-ai=allow` (`formatRequiredTag`).
pub fn format_required_tag(tag: &CloudRequiredTag) -> String {
    format!("{}={}", tag.key, tag.value)
}

/// Whether the tags a resource carries hold the required one exactly (`carriesRequiredTag`):
/// AWS compares keys and values exactly; Azure tag names are case-insensitive (values are not);
/// Google Cloud labels are lowercase, compared lowercased.
pub fn carries_required_tag(
    provider: CloudProvider,
    tag: &CloudRequiredTag,
    tags: &BTreeMap<String, String>,
) -> bool {
    tags.iter().any(|(key, value)| match provider {
        CloudProvider::Azure => key.to_lowercase() == tag.key.to_lowercase() && *value == tag.value,
        CloudProvider::Gcp => {
            key.to_lowercase() == tag.key.to_lowercase()
                && value.to_lowercase() == tag.value.to_lowercase()
        }
        CloudProvider::Aws => *key == tag.key && *value == tag.value,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(pairs: &[(&str, &str)], provider: CloudProvider) -> CloudAgentSettings {
        parse_cloud_agent_settings(&EnvSource::from_pairs(pairs.iter().copied()), provider)
    }

    #[test]
    fn an_agent_changes_only_what_its_settings_name_and_nothing_on_a_setting_it_cannot_read() {
        let all = settings(&[], CloudProvider::Aws);
        assert!(!all.operations_limited);
        assert_eq!(
            all.enabled_operations,
            get_cloud_change_names(CloudProvider::Aws)
        );
        let some = settings(
            &[(
                RESOURCE_AI_CLOUD_OPERATIONS_ENV,
                "scale-out, describe ,Scale-In,bogus,swap",
            )],
            CloudProvider::Aws,
        );
        assert_eq!(some.enabled_operations, vec!["scale-out", "scale-in"]);
        assert_eq!(some.warnings.len(), 3, "{:?}", some.warnings);
        let none = settings(
            &[(RESOURCE_AI_CLOUD_OPERATIONS_ENV, "bogus")],
            CloudProvider::Gcp,
        );
        assert!(none.enabled_operations.is_empty() && none.operations_limited);
        assert!(none
            .warnings
            .iter()
            .any(|warning| warning.contains("makes no change at all")));

        let tag = settings(
            &[(RESOURCE_AI_CLOUD_REQUIRED_TAG_ENV, " team = ops ")],
            CloudProvider::Aws,
        );
        assert_eq!(
            tag.required_tag,
            Some(CloudRequiredTag {
                key: "team".into(),
                value: "ops".into()
            })
        );
        let bad_tag = settings(
            &[(RESOURCE_AI_CLOUD_REQUIRED_TAG_ENV, "=x")],
            CloudProvider::Aws,
        );
        assert!(bad_tag.required_tag_problem.is_some());

        let role = "arn:aws:iam::123456789012:role/OneUptimeAiAgentWrite";
        assert_eq!(
            settings(
                &[(RESOURCE_AI_AWS_WRITE_ROLE_ARN_ENV, role)],
                CloudProvider::Aws
            )
            .aws_write_role_arn
            .as_deref(),
            Some(role)
        );
        assert!(settings(
            &[(
                RESOURCE_AI_AWS_WRITE_ROLE_ARN_ENV,
                "arn:aws:iam::123:role/x"
            )],
            CloudProvider::Aws
        )
        .aws_write_role_problem
        .is_some());
        let elsewhere = settings(
            &[(RESOURCE_AI_AWS_WRITE_ROLE_ARN_ENV, role)],
            CloudProvider::Gcp,
        );
        assert_eq!(elsewhere.aws_write_role_arn, None);
        assert_eq!(elsewhere.warnings.len(), 1);

        let account = "oneuptime-ai-agent-write@my-project.iam.gserviceaccount.com";
        let gcp = settings(
            &[(RESOURCE_AI_GCP_WRITE_SERVICE_ACCOUNT_ENV, account)],
            CloudProvider::Gcp,
        );
        assert_eq!(gcp.gcp_write_service_account.as_deref(), Some(account));
        assert_eq!(get_service_account_project(account), "my-project");
        assert!(settings(
            &[(RESOURCE_AI_GCP_WRITE_SERVICE_ACCOUNT_ENV, "a@b.c")],
            CloudProvider::Gcp
        )
        .gcp_write_service_account_problem
        .is_some());

        let identity = "/subscriptions/00000000-0000-0000-0000-0000000000AB/resourceGroups/oneuptime-ai-agent/providers/Microsoft.ManagedIdentity/userAssignedIdentities/oneuptime-ai-agent-write";
        let azure = settings(
            &[
                (RESOURCE_AI_AZURE_WRITE_IDENTITY_ENV, identity),
                (
                    RESOURCE_AI_AZURE_WRITE_PRINCIPAL_ID_ENV,
                    "11111111-2222-3333-4444-55555555555A",
                ),
            ],
            CloudProvider::Azure,
        );
        let parsed = azure
            .azure_write_identity
            .clone()
            .unwrap_or_else(|| AzureWriteIdentity {
                resource_id: String::new(),
                subscription_id: String::new(),
                resource_group: String::new(),
                name: String::new(),
            });
        assert_eq!(
            parsed.subscription_id,
            "00000000-0000-0000-0000-0000000000ab"
        );
        assert_eq!(parsed.name, "oneuptime-ai-agent-write");
        assert_eq!(
            azure.azure_write_principal_id.as_deref(),
            Some("11111111-2222-3333-4444-55555555555a")
        );
        assert!(describe_azure_write_identity_elsewhere(
            &parsed,
            "00000000-0000-0000-0000-0000000000AB"
        )
        .is_none());
        assert!(describe_azure_write_identity_elsewhere(
            &parsed,
            "99999999-0000-0000-0000-0000000000ab"
        )
        .is_some());
        let bad = settings(
            &[(RESOURCE_AI_AZURE_WRITE_IDENTITY_ENV, "/subscriptions/x")],
            CloudProvider::Azure,
        );
        assert!(bad.azure_write_identity_problem.is_some());
    }

    #[test]
    fn a_required_tag_is_compared_as_each_cloud_compares_it() {
        let tag = CloudRequiredTag {
            key: "Team".into(),
            value: "Ops".into(),
        };
        let tags = |key: &str, value: &str| BTreeMap::from([(key.to_string(), value.to_string())]);
        assert!(carries_required_tag(
            CloudProvider::Aws,
            &tag,
            &tags("Team", "Ops")
        ));
        assert!(!carries_required_tag(
            CloudProvider::Aws,
            &tag,
            &tags("team", "Ops")
        ));
        assert!(carries_required_tag(
            CloudProvider::Azure,
            &tag,
            &tags("team", "Ops")
        ));
        assert!(!carries_required_tag(
            CloudProvider::Azure,
            &tag,
            &tags("team", "ops")
        ));
        assert!(carries_required_tag(
            CloudProvider::Gcp,
            &tag,
            &tags("team", "ops")
        ));
    }
}
