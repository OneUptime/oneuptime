//! Attack account change extraction across Okta, Entra ID, Google Workspace, and AWS IAM.

use super::aws_policy::*;
use super::*;
use crate::security_case_context::matches::SecurityCaseMatchesJson;
use chrono::DateTime;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

// ============================================================================
// 4. AttackAccountChanges (`AttackAccountChanges.ts`)
// ============================================================================

/// Product an account change happened in (`AccountChangeProvider`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AccountChangeProvider {
    /// Okta.
    Okta,
    /// Microsoft Entra ID.
    EntraId,
    /// Google Workspace.
    GoogleWorkspace,
    /// AWS IAM.
    Aws,
}

impl AccountChangeProvider {
    /// Display name matching Node enum values.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Okta => "Okta",
            Self::EntraId => "Microsoft Entra ID",
            Self::GoogleWorkspace => "Google Workspace",
            Self::Aws => "AWS",
        }
    }
}

/// What the attack change gave (`AccountChangeKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AccountChangeKind {
    /// Admin role or privilege.
    AdminRole,
    /// IAM policy (managed or inline).
    Policy,
    /// Group membership.
    Group,
    /// App assignment or OAuth consent.
    App,
    /// Second factor / MFA device.
    MfaDevice,
    /// API token, app secret/cert, or IAM access key.
    Key,
    /// IAM console login profile.
    Password,
    /// Created user account or IAM role.
    Account,
    /// IAM role trust policy update.
    Trust,
}

impl AccountChangeKind {
    /// Wire value matching Node enum.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AdminRole => "AdminRole",
            Self::Policy => "Policy",
            Self::Group => "Group",
            Self::App => "App",
            Self::MfaDevice => "MfaDevice",
            Self::Key => "Key",
            Self::Password => "Password",
            Self::Account => "Account",
            Self::Trust => "Trust",
        }
    }
}

/// Whether the change was made to a user account or an IAM role (`AccountChangeSubject`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AccountChangeSubject {
    /// User account.
    Account,
    /// IAM role.
    Role,
}

impl AccountChangeSubject {
    /// Wire value matching Node enum.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Account => "Account",
            Self::Role => "Role",
        }
    }
}

/// CloudTrail event metadata for a policy document write (`AccountChangePolicyEvent`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountChangePolicyEvent {
    /// CloudTrail `eventID`.
    pub event_id: String,
    /// CloudTrail `awsRegion`.
    pub region: String,
}

/// One persistence/access change recorded in a case's events (`AccountChange`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountChange {
    /// Product.
    pub provider: AccountChangeProvider,
    /// Change kind.
    pub kind: AccountChangeKind,
    /// User account or IAM role.
    pub subject: AccountChangeSubject,
    /// Account / app / role name.
    pub account: String,
    /// Product-internal id of the account/app/role.
    pub account_id: String,
    /// Object id (group id, role template id, policy ARN, access key id, etc.).
    pub object_id: String,
    /// Object display name.
    pub object_name: String,
    /// Secondary id (Entra app role id).
    pub detail_id: String,
    /// Entra key owner type (`"Application"` or `"ServicePrincipal"`).
    pub owner_type: String,
    /// 12-digit AWS account id (empty for non-AWS).
    pub cloud_account_id: String,
    /// CloudConnection UUID that ingested the event.
    pub cloud_connection_id: String,
    /// Policy documents set on this resource, oldest first.
    pub policy_documents: Vec<String>,
    /// CloudTrail event metadata parallel to `policy_documents`.
    pub policy_document_events: Vec<AccountChangePolicyEvent>,
    /// Source event name.
    pub event_name: String,
    /// Source event UID.
    pub event_uid: String,
    /// Event timestamp ISO text.
    pub time: String,
}

/// Maximum changes checked for one case (`ACCOUNT_CHANGES_MAX`).
pub const ACCOUNT_CHANGES_MAX: usize = 20;

/// AWS IAM calls that write an inline policy (`AWS_IAM_INLINE_POLICY_CALLS`).
pub const AWS_IAM_INLINE_POLICY_CALLS: &[&str] = &["PutUserPolicy", "PutRolePolicy"];

pub(super) const OKTA_PRODUCT: &str = "Okta System Log";
pub(super) const ENTRA_ID_PRODUCT: &str = "Microsoft Entra ID";
pub(super) const GOOGLE_WORKSPACE_PRODUCT: &str = "Google Workspace";
pub(super) const OKTA_PLACEHOLDER: &str = "unknown";
pub(super) const CLOUD_AUDIT_ACCOUNT_ATTRIBUTE: &str = "oneuptime.cloud.account_id";
pub(super) const CLOUD_AUDIT_CONNECTION_ATTRIBUTE: &str = "oneuptime.cloud.connection_id";
pub(super) const CLOUDTRAIL_EVENT_UID_PREFIX: &str = "cloudtrail:";

/// Strips quotes and single-element brackets from an Entra ID modified property value
/// (`readEntraPropertyValue`).
pub fn read_entra_property_value(value: &str) -> String {
    let mut text = value.trim();
    if text.starts_with('[') && text.ends_with(']') && text.len() >= 2 {
        text = text[1..text.len() - 1].trim();
    }
    text.replace('"', "").trim().to_string()
}

/// Extracts a UUID `KeyIdentifier=...` from Entra ID's `KeyDescription` (`readEntraKeyIdentifier`).
pub fn read_entra_key_identifier(description: &str) -> String {
    let Some(idx) = description.find("KeyIdentifier=") else {
        return String::new();
    };
    let rest = &description[idx + "KeyIdentifier=".len()..];
    if rest.len() < 36 {
        return String::new();
    }
    let candidate = &rest[..36];
    if candidate
        .bytes()
        .all(|b| b.is_ascii_hexdigit() || b == b'-')
    {
        candidate.to_lowercase()
    } else {
        String::new()
    }
}

pub(super) fn read_entra_key_display_name(description: &str) -> String {
    let Some(idx) = description.find("DisplayName=") else {
        return String::new();
    };
    let rest = &description[idx + "DisplayName=".len()..];
    let end = rest.find([']', ',']).unwrap_or(rest.len());
    rest[..end].trim().to_string()
}

/// Extracts a managed policy name from its ARN (`readAwsPolicyName`).
pub fn read_aws_policy_name(policy_arn: &str) -> String {
    let trimmed = policy_arn.trim();
    match trimmed.rfind('/') {
        Some(pos) => {
            let tail = trimmed[pos + 1..].trim();
            if tail.is_empty() {
                trimmed.to_string()
            } else {
                tail.to_string()
            }
        }
        None => trimmed.to_string(),
    }
}

pub(super) fn read_indexed_attributes(
    event: &Value,
    prefix: &str,
) -> Vec<BTreeMap<String, String>> {
    let Some(attrs) = event_attributes(event) else {
        return Vec::new();
    };
    let start = format!("{prefix}.");
    let mut items: BTreeMap<usize, BTreeMap<String, String>> = BTreeMap::new();
    for (key, val) in attrs {
        let Some(rest) = key.strip_prefix(&start) else {
            continue;
        };
        let Some((idx_str, field)) = rest.split_once('.') else {
            continue;
        };
        let Ok(idx) = idx_str.parse::<usize>() else {
            continue;
        };
        if idx > 50 {
            continue;
        }
        let text = val.as_str().map(str::trim).unwrap_or("").to_string();
        items
            .entry(idx)
            .or_default()
            .insert(field.to_string(), text);
    }
    items.into_values().collect()
}

pub(super) fn is_event_product(event: &Value, product: &str) -> bool {
    event_field(event, "productName").eq_ignore_ascii_case(product)
}

#[derive(Default)]
pub(super) struct ChangeDraft {
    pub(super) subject: Option<AccountChangeSubject>,
    pub(super) account: String,
    pub(super) account_id: String,
    pub(super) object_id: String,
    pub(super) object_name: String,
    pub(super) detail_id: String,
    pub(super) owner_type: String,
    pub(super) cloud_account_id: String,
    pub(super) cloud_connection_id: String,
    pub(super) policy_documents: Vec<String>,
    pub(super) policy_document_events: Vec<AccountChangePolicyEvent>,
    pub(super) event_name: String,
}

pub(super) fn finalize_change(
    event: &Value,
    provider: AccountChangeProvider,
    kind: AccountChangeKind,
    draft: ChangeDraft,
) -> Option<AccountChange> {
    let account = draft.account.trim().to_string();
    if account.is_empty() {
        return None;
    }
    let mut docs = Vec::new();
    let mut doc_events = Vec::new();
    for (idx, policy) in draft.policy_documents.into_iter().enumerate() {
        if !policy.trim().is_empty() {
            docs.push(policy);
            doc_events.push(
                draft
                    .policy_document_events
                    .get(idx)
                    .cloned()
                    .unwrap_or_default(),
            );
        }
    }
    Some(AccountChange {
        provider,
        kind,
        subject: draft.subject.unwrap_or(AccountChangeSubject::Account),
        account,
        account_id: draft.account_id.trim().to_string(),
        object_id: draft.object_id.trim().to_string(),
        object_name: draft.object_name.trim().to_string(),
        detail_id: draft.detail_id.trim().to_string(),
        owner_type: draft.owner_type.trim().to_string(),
        cloud_account_id: draft.cloud_account_id.trim().to_string(),
        cloud_connection_id: draft.cloud_connection_id.trim().to_string(),
        policy_documents: docs,
        policy_document_events: doc_events,
        event_name: draft.event_name,
        event_uid: event_field(event, "eventUid"),
        time: event_field(event, "time"),
    })
}

pub(super) struct OktaTarget {
    pub(super) id: String,
    pub(super) target_type: String,
    pub(super) alternate_id: String,
    pub(super) display_name: String,
}

pub(super) fn okta_targets(event: &Value) -> Vec<OktaTarget> {
    read_indexed_attributes(event, "target")
        .into_iter()
        .map(|item| {
            let alt = item.get("alternateId").cloned().unwrap_or_default();
            OktaTarget {
                id: item.get("id").cloned().unwrap_or_default(),
                target_type: item
                    .get("type")
                    .map(|s| s.to_lowercase())
                    .unwrap_or_default(),
                alternate_id: if alt.eq_ignore_ascii_case(OKTA_PLACEHOLDER) {
                    String::new()
                } else {
                    alt
                },
                display_name: item.get("displayName").cloned().unwrap_or_default(),
            }
        })
        .collect()
}

pub(super) fn okta_target_name(target: Option<&OktaTarget>) -> String {
    let Some(t) = target else {
        return String::new();
    };
    if !t.alternate_id.is_empty() {
        t.alternate_id.clone()
    } else {
        t.display_name.clone()
    }
}

/// Reads an Okta System Log account change (`readOktaAccountChange`).
pub fn read_okta_account_change(event: &Value) -> Option<AccountChange> {
    let event_type = event_attr(event, "eventType").to_lowercase();
    let result = event_attr(event, "outcome.result").to_uppercase();
    if event_type.is_empty() || (!result.is_empty() && result != "SUCCESS" && result != "ALLOW") {
        return None;
    }
    let targets = okta_targets(event);
    let user = targets.iter().find(|t| t.target_type == "user");
    let other = targets.iter().find(|t| t.target_type != "user");
    let mut account = okta_target_name(user);
    if account.is_empty() {
        account = event_field(event, "targetUser");
    }
    let account_id = user.map(|u| u.id.clone()).unwrap_or_default();

    match event_type.as_str() {
        "group.user_membership.add" => finalize_change(
            event,
            AccountChangeProvider::Okta,
            AccountChangeKind::Group,
            ChangeDraft {
                account,
                account_id,
                object_id: other.map(|o| o.id.clone()).unwrap_or_default(),
                object_name: other
                    .map(|o| {
                        if !o.display_name.is_empty() {
                            o.display_name.clone()
                        } else {
                            o.alternate_id.clone()
                        }
                    })
                    .unwrap_or_default(),
                event_name: event_type,
                ..ChangeDraft::default()
            },
        ),
        "user.account.privilege.grant" => finalize_change(
            event,
            AccountChangeProvider::Okta,
            AccountChangeKind::AdminRole,
            ChangeDraft {
                account,
                account_id,
                object_name: event_attr(event, "debugContext.debugData.privilegeGranted"),
                event_name: event_type,
                ..ChangeDraft::default()
            },
        ),
        "user.mfa.factor.activate" => {
            let mut object_name = other.map(|o| o.display_name.clone()).unwrap_or_default();
            if object_name.is_empty() {
                object_name = event_attr(event, "debugContext.debugData.factor");
            }
            if object_name.is_empty() {
                object_name = event_attr(event, "debugContext.debugData.authenticatorType");
            }
            finalize_change(
                event,
                AccountChangeProvider::Okta,
                AccountChangeKind::MfaDevice,
                ChangeDraft {
                    account,
                    account_id,
                    object_id: other.map(|o| o.id.clone()).unwrap_or_default(),
                    object_name,
                    event_name: event_type,
                    ..ChangeDraft::default()
                },
            )
        }
        "application.user_membership.add" => finalize_change(
            event,
            AccountChangeProvider::Okta,
            AccountChangeKind::App,
            ChangeDraft {
                account,
                account_id,
                object_id: other.map(|o| o.id.clone()).unwrap_or_default(),
                object_name: other
                    .map(|o| {
                        if !o.display_name.is_empty() {
                            o.display_name.clone()
                        } else {
                            o.alternate_id.clone()
                        }
                    })
                    .unwrap_or_default(),
                event_name: event_type,
                ..ChangeDraft::default()
            },
        ),
        "system.api_token.create" => {
            let principal = event_field(event, "principalUser");
            finalize_change(
                event,
                AccountChangeProvider::Okta,
                AccountChangeKind::Key,
                ChangeDraft {
                    account: if !principal.is_empty() {
                        principal
                    } else {
                        account
                    },
                    account_id: event_attr(event, "actor.id"),
                    object_id: other.map(|o| o.id.clone()).unwrap_or_default(),
                    object_name: other.map(|o| o.display_name.clone()).unwrap_or_default(),
                    event_name: event_type,
                    ..ChangeDraft::default()
                },
            )
        }
        "user.lifecycle.create" => finalize_change(
            event,
            AccountChangeProvider::Okta,
            AccountChangeKind::Account,
            ChangeDraft {
                account,
                account_id,
                event_name: event_type,
                ..ChangeDraft::default()
            },
        ),
        _ => None,
    }
}

pub(super) struct EntraTarget {
    pub(super) id: String,
    pub(super) target_type: String,
    pub(super) name: String,
    pub(super) properties: BTreeMap<String, String>,
}

pub(super) fn entra_targets(event: &Value) -> Vec<EntraTarget> {
    read_indexed_attributes(event, "targetResources")
        .into_iter()
        .map(|item| {
            let mut properties = BTreeMap::new();
            for index in 0..50 {
                let name_key = format!("modifiedProperties.{index}.displayName");
                if let Some(prop_name) = item.get(&name_key) {
                    let val_key = format!("modifiedProperties.{index}.newValue");
                    let raw = item.get(&val_key).map(String::as_str).unwrap_or("");
                    properties.insert(prop_name.clone(), read_entra_property_value(raw));
                }
            }
            let upn = item.get("userPrincipalName").cloned().unwrap_or_default();
            let display = item.get("displayName").cloned().unwrap_or_default();
            EntraTarget {
                id: item.get("id").cloned().unwrap_or_default(),
                target_type: item
                    .get("type")
                    .map(|s| s.to_lowercase())
                    .unwrap_or_default(),
                name: if !upn.is_empty() { upn } else { display },
                properties,
            }
        })
        .collect()
}

pub(super) fn entra_find_property(targets: &[EntraTarget], name: &str) -> String {
    for target in targets {
        if let Some(val) = target.properties.get(name) {
            if !val.is_empty() {
                return val.clone();
            }
        }
    }
    String::new()
}

pub(super) fn entra_activity_kind(activity_lower: &str) -> Option<AccountChangeKind> {
    Some(match activity_lower {
        "add member to role" => AccountChangeKind::AdminRole,
        "add member to group" => AccountChangeKind::Group,
        "add app role assignment to user" => AccountChangeKind::App,
        "user registered security info" | "admin registered security info" => {
            AccountChangeKind::MfaDevice
        }
        "add service principal credentials"
        | "update application – certificates and secrets management"
        | "update application - certificates and secrets management" => AccountChangeKind::Key,
        "add user" => AccountChangeKind::Account,
        _ => return None,
    })
}

/// Reads a Microsoft Entra ID audit-log account change (`readEntraIdAccountChange`).
pub fn read_entra_id_account_change(event: &Value) -> Option<AccountChange> {
    let entra_log = event_attr(event, "entra.log");
    if !entra_log.is_empty() && entra_log != "AuditLogs" {
        return None;
    }
    let raw_activity = {
        let a = event_attr(event, "activityDisplayName");
        if !a.is_empty() {
            a
        } else {
            event_field(event, "activityName")
        }
    };
    let kind = entra_activity_kind(&raw_activity.to_lowercase())?;
    let result = event_attr(event, "result").to_lowercase();
    if !result.is_empty() && result != "success" {
        return None;
    }

    let targets = entra_targets(event);
    let of_type = |ty: &str| targets.iter().find(|t| t.target_type == ty);
    let user = of_type("user");
    let account = user
        .map(|u| u.name.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| event_field(event, "targetUser"));
    let account_id = user.map(|u| u.id.clone()).unwrap_or_default();

    match kind {
        AccountChangeKind::AdminRole => {
            let role = of_type("role");
            let object_id = [
                entra_find_property(&targets, "Role.TemplateId"),
                entra_find_property(&targets, "Role.ObjectID"),
                role.map(|r| r.id.clone()).unwrap_or_default(),
            ]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or_default();
            let object_name = [
                entra_find_property(&targets, "Role.DisplayName"),
                role.map(|r| r.name.clone()).unwrap_or_default(),
            ]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or_default();
            finalize_change(
                event,
                AccountChangeProvider::EntraId,
                kind,
                ChangeDraft {
                    account,
                    account_id,
                    object_id,
                    object_name,
                    event_name: raw_activity,
                    ..ChangeDraft::default()
                },
            )
        }
        AccountChangeKind::Group => {
            let group = of_type("group");
            let object_id = group
                .map(|g| g.id.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| entra_find_property(&targets, "Group.ObjectID"));
            let object_name = group
                .map(|g| g.name.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| entra_find_property(&targets, "Group.DisplayName"));
            finalize_change(
                event,
                AccountChangeProvider::EntraId,
                kind,
                ChangeDraft {
                    account,
                    account_id,
                    object_id,
                    object_name,
                    event_name: raw_activity,
                    ..ChangeDraft::default()
                },
            )
        }
        AccountChangeKind::App => {
            let sp = of_type("serviceprincipal");
            let object_id = sp
                .map(|s| s.id.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| entra_find_property(&targets, "ServicePrincipal.ObjectID"));
            let object_name = sp
                .map(|s| s.name.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| entra_find_property(&targets, "ServicePrincipal.DisplayName"));
            finalize_change(
                event,
                AccountChangeProvider::EntraId,
                kind,
                ChangeDraft {
                    account,
                    account_id,
                    object_id,
                    object_name,
                    detail_id: entra_find_property(&targets, "AppRole.Id"),
                    event_name: raw_activity,
                    ..ChangeDraft::default()
                },
            )
        }
        AccountChangeKind::MfaDevice => finalize_change(
            event,
            AccountChangeProvider::EntraId,
            kind,
            ChangeDraft {
                account,
                account_id,
                object_name: event_attr(event, "resultReason"),
                event_name: raw_activity,
                ..ChangeDraft::default()
            },
        ),
        AccountChangeKind::Key => {
            let owner = of_type("application").or_else(|| of_type("serviceprincipal"));
            let key_desc = entra_find_property(&targets, "KeyDescription");
            finalize_change(
                event,
                AccountChangeProvider::EntraId,
                kind,
                ChangeDraft {
                    account: owner.map(|o| o.name.clone()).unwrap_or_default(),
                    account_id: owner.map(|o| o.id.clone()).unwrap_or_default(),
                    owner_type: if owner.is_some_and(|o| o.target_type == "application") {
                        "Application".to_string()
                    } else {
                        "ServicePrincipal".to_string()
                    },
                    object_id: read_entra_key_identifier(&key_desc),
                    object_name: read_entra_key_display_name(&key_desc),
                    event_name: raw_activity,
                    ..ChangeDraft::default()
                },
            )
        }
        AccountChangeKind::Account => finalize_change(
            event,
            AccountChangeProvider::EntraId,
            kind,
            ChangeDraft {
                account,
                account_id,
                event_name: raw_activity,
                ..ChangeDraft::default()
            },
        ),
        _ => None,
    }
}

/// Reads a Google Workspace audit-log account change (`readGoogleWorkspaceAccountChange`).
pub fn read_google_workspace_account_change(event: &Value) -> Option<AccountChange> {
    let application = event_attr(event, "id.applicationName");
    let name = event_attr(event, "event.name");
    let actor = {
        let email = event_attr(event, "actor.email");
        if !email.is_empty() {
            email
        } else {
            event_field(event, "principalUser")
        }
    };
    let user_email = event_attr(event, "parameters.USER_EMAIL");

    if application == "admin" {
        return match name.as_str() {
            "GRANT_ADMIN_PRIVILEGE" => finalize_change(
                event,
                AccountChangeProvider::GoogleWorkspace,
                AccountChangeKind::AdminRole,
                ChangeDraft {
                    account: user_email,
                    object_id: "SUPER_ADMIN".to_string(),
                    object_name: "Super Admin".to_string(),
                    event_name: name,
                    ..ChangeDraft::default()
                },
            ),
            "ASSIGN_ROLE" => finalize_change(
                event,
                AccountChangeProvider::GoogleWorkspace,
                AccountChangeKind::AdminRole,
                ChangeDraft {
                    account: user_email,
                    object_name: event_attr(event, "parameters.ROLE_NAME"),
                    event_name: name,
                    ..ChangeDraft::default()
                },
            ),
            "ADD_GROUP_MEMBER" => finalize_change(
                event,
                AccountChangeProvider::GoogleWorkspace,
                AccountChangeKind::Group,
                ChangeDraft {
                    account: user_email,
                    object_name: event_attr(event, "parameters.GROUP_EMAIL"),
                    event_name: name,
                    ..ChangeDraft::default()
                },
            ),
            "CREATE_USER" => finalize_change(
                event,
                AccountChangeProvider::GoogleWorkspace,
                AccountChangeKind::Account,
                ChangeDraft {
                    account: user_email,
                    event_name: name,
                    ..ChangeDraft::default()
                },
            ),
            _ => None,
        };
    }

    if application == "token" && name == "authorize" {
        let client_id = event_attr(event, "parameters.client_id");
        let app_name = event_attr(event, "parameters.app_name");
        return finalize_change(
            event,
            AccountChangeProvider::GoogleWorkspace,
            AccountChangeKind::App,
            ChangeDraft {
                account: actor,
                object_id: client_id.clone(),
                object_name: if !app_name.is_empty() {
                    app_name
                } else {
                    client_id
                },
                event_name: name,
                ..ChangeDraft::default()
            },
        );
    }

    if application == "user_accounts" && name == "2sv_enroll" {
        let affected = event_attr(event, "parameters.affected_email_address");
        return finalize_change(
            event,
            AccountChangeProvider::GoogleWorkspace,
            AccountChangeKind::MfaDevice,
            ChangeDraft {
                account: if !affected.is_empty() {
                    affected
                } else {
                    actor
                },
                event_name: name,
                ..ChangeDraft::default()
            },
        );
    }

    None
}

pub(super) fn aws_user_change_kind(event_name: &str) -> Option<AccountChangeKind> {
    Some(match event_name {
        "CreateAccessKey" => AccountChangeKind::Key,
        "CreateLoginProfile" => AccountChangeKind::Password,
        "AttachUserPolicy" | "PutUserPolicy" => AccountChangeKind::Policy,
        "AddUserToGroup" => AccountChangeKind::Group,
        "EnableMFADevice" => AccountChangeKind::MfaDevice,
        "CreateUser" => AccountChangeKind::Account,
        _ => return None,
    })
}

pub(super) fn aws_role_change_kind(event_name: &str) -> Option<AccountChangeKind> {
    Some(match event_name {
        "CreateRole" => AccountChangeKind::Account,
        "UpdateAssumeRolePolicy" => AccountChangeKind::Trust,
        "AttachRolePolicy" | "PutRolePolicy" => AccountChangeKind::Policy,
        _ => return None,
    })
}

pub(super) fn read_aws_account_id_from_event(event: &Value) -> String {
    for key in [
        "recipientAccountId",
        CLOUD_AUDIT_ACCOUNT_ATTRIBUTE,
        "userIdentity.accountId",
    ] {
        let val = event_attr(event, key);
        if is_aws_account_id(&val) {
            return val;
        }
    }
    String::new()
}

pub(super) fn read_policy_event(event: &Value) -> AccountChangePolicyEvent {
    let uid = event_field(event, "eventUid");
    let event_id = {
        let direct = event_attr(event, "eventID");
        if !direct.is_empty() {
            direct
        } else {
            uid.strip_prefix(CLOUDTRAIL_EVENT_UID_PREFIX)
                .map(str::trim)
                .unwrap_or("")
                .to_string()
        }
    };
    AccountChangePolicyEvent {
        event_id,
        region: event_attr(event, "awsRegion"),
    }
}

pub(super) fn read_policy_doc_and_event(
    event: &Value,
) -> (Vec<String>, Vec<AccountChangePolicyEvent>) {
    (
        vec![event_attr(event, "requestParameters.policyDocument")],
        vec![read_policy_event(event)],
    )
}

pub(super) fn read_inline_policy_docs(
    event: &Value,
    event_name: &str,
) -> (Vec<String>, Vec<AccountChangePolicyEvent>) {
    if AWS_IAM_INLINE_POLICY_CALLS.contains(&event_name) {
        read_policy_doc_and_event(event)
    } else {
        (Vec::new(), Vec::new())
    }
}

/// Reads an AWS CloudTrail IAM account or role change (`readAwsAccountChange`).
pub fn read_aws_account_change(event: &Value) -> Option<AccountChange> {
    let event_name = event_attr(event, "eventName");
    let role_kind = aws_role_change_kind(&event_name);
    let user_kind = aws_user_change_kind(&event_name);
    let kind = user_kind.or(role_kind)?;

    if event_attr(event, "eventSource") != "iam.amazonaws.com"
        || !event_attr(event, "errorCode").is_empty()
    {
        return None;
    }

    let cloud_account_id = read_aws_account_id_from_event(event);
    let cloud_connection_id = event_attr(event, CLOUD_AUDIT_CONNECTION_ATTRIBUTE);

    if let Some(rk) = role_kind {
        let policy_arn = event_attr(event, "requestParameters.policyArn");
        let role_name = event_attr(event, "requestParameters.roleName");
        return match rk {
            AccountChangeKind::Account => finalize_change(
                event,
                AccountChangeProvider::Aws,
                rk,
                ChangeDraft {
                    subject: Some(AccountChangeSubject::Role),
                    account: role_name,
                    account_id: event_attr(event, "responseElements.role.roleId"),
                    cloud_account_id,
                    cloud_connection_id,
                    event_name,
                    ..ChangeDraft::default()
                },
            ),
            AccountChangeKind::Trust => {
                let (docs, doc_events) = read_policy_doc_and_event(event);
                finalize_change(
                    event,
                    AccountChangeProvider::Aws,
                    rk,
                    ChangeDraft {
                        subject: Some(AccountChangeSubject::Role),
                        account: role_name,
                        cloud_account_id,
                        cloud_connection_id,
                        policy_documents: docs,
                        policy_document_events: doc_events,
                        event_name,
                        ..ChangeDraft::default()
                    },
                )
            }
            AccountChangeKind::Policy => {
                let (object_id, object_name, docs, doc_events) = if !policy_arn.is_empty() {
                    (
                        policy_arn.clone(),
                        read_aws_policy_name(&policy_arn),
                        Vec::new(),
                        Vec::new(),
                    )
                } else {
                    let (d, de) = read_inline_policy_docs(event, &event_name);
                    (
                        String::new(),
                        event_attr(event, "requestParameters.policyName"),
                        d,
                        de,
                    )
                };
                finalize_change(
                    event,
                    AccountChangeProvider::Aws,
                    rk,
                    ChangeDraft {
                        subject: Some(AccountChangeSubject::Role),
                        account: role_name,
                        object_id,
                        object_name,
                        cloud_account_id,
                        cloud_connection_id,
                        policy_documents: docs,
                        policy_document_events: doc_events,
                        event_name,
                        ..ChangeDraft::default()
                    },
                )
            }
            _ => None,
        };
    }

    let user = {
        let u = event_attr(event, "requestParameters.userName");
        if !u.is_empty() {
            u
        } else {
            event_attr(event, "userIdentity.userName")
        }
    };
    let policy_arn = event_attr(event, "requestParameters.policyArn");
    let (object_id, object_name) = match kind {
        AccountChangeKind::Key => {
            let k = event_attr(event, "responseElements.accessKey.accessKeyId");
            (k.clone(), k)
        }
        AccountChangeKind::Policy => {
            if !policy_arn.is_empty() {
                (policy_arn.clone(), read_aws_policy_name(&policy_arn))
            } else {
                (
                    String::new(),
                    event_attr(event, "requestParameters.policyName"),
                )
            }
        }
        AccountChangeKind::Group => (
            String::new(),
            event_attr(event, "requestParameters.groupName"),
        ),
        AccountChangeKind::MfaDevice => {
            let s = event_attr(event, "requestParameters.serialNumber");
            (s.clone(), s)
        }
        _ => (String::new(), String::new()),
    };
    let (docs, doc_events) = if !policy_arn.is_empty() {
        (Vec::new(), Vec::new())
    } else {
        read_inline_policy_docs(event, &event_name)
    };
    finalize_change(
        event,
        AccountChangeProvider::Aws,
        kind,
        ChangeDraft {
            account: user,
            object_id,
            object_name,
            cloud_account_id,
            cloud_connection_id,
            policy_documents: docs,
            policy_document_events: doc_events,
            event_name,
            ..ChangeDraft::default()
        },
    )
}

/// Reads an attack account change from any supported provider event (`readAccountChange`).
pub fn read_account_change(event: &Value) -> Option<AccountChange> {
    if is_event_product(event, OKTA_PRODUCT) || !event_attr(event, "eventType").is_empty() {
        if let Some(okta) = read_okta_account_change(event) {
            return Some(okta);
        }
    }
    if is_event_product(event, ENTRA_ID_PRODUCT) {
        return read_entra_id_account_change(event);
    }
    if is_event_product(event, GOOGLE_WORKSPACE_PRODUCT) {
        return read_google_workspace_account_change(event);
    }
    read_aws_account_change(event)
}

pub(super) fn change_key(item: &AccountChange) -> String {
    let account_part = if !item.account_id.is_empty() {
        &item.account_id
    } else {
        &item.account
    };
    let object_part = if !item.object_id.is_empty() {
        &item.object_id
    } else {
        &item.object_name
    };
    format!(
        "{}|{}|{}|{}|{}|{}",
        item.provider.as_str(),
        item.kind.as_str(),
        item.cloud_account_id,
        item.subject.as_str(),
        account_part.to_lowercase(),
        object_part.to_lowercase(),
    )
}

pub(super) fn parse_time_ms(text: &str) -> i64 {
    DateTime::parse_from_rfc3339(text.trim())
        .map(|dt| dt.timestamp_millis())
        .unwrap_or(0)
}

#[derive(Clone)]
pub(super) struct PolicyWrite {
    pub(super) time: String,
    pub(super) policy: String,
    pub(super) event: AccountChangePolicyEvent,
}

pub(super) fn policy_write_key(write: &PolicyWrite) -> String {
    if read_aws_policy_document(Some(&write.policy)).is_some() {
        write.policy.clone()
    } else {
        format!("{}\n{}", write.event.event_id, write.policy)
    }
}

/// Extracts deduplicated attack account changes from matched detections and kept case events,
/// oldest first, capped at [`ACCOUNT_CHANGES_MAX`] (`getAttackAccountChanges`).
pub fn get_attack_account_changes(
    matches: Option<&SecurityCaseMatchesJson>,
    kept_events: &[Value],
) -> Vec<AccountChange> {
    let mut all_events: Vec<&Value> = Vec::new();
    if let Some(m) = matches {
        for detection in &m.detections {
            for event in &detection.events {
                all_events.push(event);
            }
        }
    }
    for event in kept_events {
        all_events.push(event);
    }

    let mut order: Vec<String> = Vec::new();
    let mut changes: HashMap<String, AccountChange> = HashMap::new();
    let mut policy_docs: HashMap<String, Vec<PolicyWrite>> = HashMap::new();

    for event in all_events {
        let Some(found) = read_account_change(event) else {
            continue;
        };
        let key = change_key(&found);
        for (idx, policy) in found.policy_documents.iter().enumerate() {
            let ev = found
                .policy_document_events
                .get(idx)
                .cloned()
                .unwrap_or_default();
            policy_docs
                .entry(key.clone())
                .or_default()
                .push(PolicyWrite {
                    time: found.time.clone(),
                    policy: policy.clone(),
                    event: ev,
                });
        }
        match changes.get(&key) {
            None => {
                order.push(key.clone());
                changes.insert(key, found);
            }
            Some(known) if parse_time_ms(&found.time) < parse_time_ms(&known.time) => {
                changes.insert(key, found);
            }
            _ => {}
        }
    }

    let mut result: Vec<AccountChange> = order
        .into_iter()
        .filter_map(|key| {
            let mut item = changes.remove(&key)?;
            if let Some(mut policies) = policy_docs.remove(&key) {
                policies.sort_by_key(|p| parse_time_ms(&p.time));
                let mut ordered: Vec<PolicyWrite> = Vec::new();
                for entry in policies {
                    let ek = policy_write_key(&entry);
                    if let Some(pos) = ordered.iter().position(|w| policy_write_key(w) == ek) {
                        ordered.remove(pos);
                    }
                    ordered.push(entry);
                }
                item.policy_documents = ordered.iter().map(|w| w.policy.clone()).collect();
                item.policy_document_events = ordered.into_iter().map(|w| w.event).collect();
            }
            Some(item)
        })
        .collect();

    result.sort_by_key(|item| parse_time_ms(&item.time));
    result.truncate(ACCOUNT_CHANGES_MAX);
    result
}
