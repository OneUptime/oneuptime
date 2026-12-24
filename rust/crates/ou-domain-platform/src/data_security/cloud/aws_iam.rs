//! Who can reach an AWS bucket or DynamoDB table through IAM policies (Node's
//! `Server/Utils/DataSecurity/Cloud/Aws/AwsIamAccess.ts` at `9d77202ce4e`).

use super::super::access::{is_access_unused, level, AccessEntry, UNUSED_ACCESS_DAYS};
use super::super::kinds::kind;
use super::aws_policy::{
    describe_principal, has_restricting_condition, is_account_id, policy_values, read_principals,
    wildcard_matches, PolicyPrincipalKind,
};
use super::principal_type;
use chrono::{DateTime, Duration, Utc};
use ou_domain_core::cloud_savings::xml::read_children;
use percent_encoding::percent_decode_str;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// The kinds whose reach is read from IAM (`IAM_READ_STORE_KINDS`).
pub const IAM_READ_STORE_KINDS: &[&str] = &[kind::AWS_S3_BUCKET, kind::AWS_DYNAMODB_TABLE];

/// Maximum identities kept from one account's authorization listing (`MAX_IAM_IDENTITIES`).
pub const MAX_IAM_IDENTITIES: usize = 5000;
/// Maximum `GetAccountAuthorizationDetails` pages (`MAX_IAM_PAGES`).
pub const MAX_IAM_PAGES: usize = 40;
/// `MaxItems` per `GetAccountAuthorizationDetails` page (`IAM_PAGE_SIZE`).
pub const IAM_PAGE_SIZE: usize = 500;
/// Maximum IAM access entries kept per store (`MAX_IAM_ENTRIES_PER_STORE`).
pub const MAX_IAM_ENTRIES_PER_STORE: usize = 200;
/// Longest `grantedVia` text (`MAX_VIA_LENGTH`).
const MAX_VIA_LENGTH: usize = 500;

/// How what IAM grants begins to be named ([`AccessEntry::granted_via`]): by the policy of an
/// identity's own, by its group's, and by the role that others may assume.
pub const IAM_GRANTS: [&str; 4] = [
    "IAM policy ",
    "Inline IAM policy ",
    "Group ",
    "Can assume role ",
];

const INLINE_POLICY_PREFIX: &str = "inline policy ";
const GROUP_PREFIX: &str = "group ";
const GROUP_SEPARATOR: &str = ": ";

const ASSUME_ROLE_ACTIONS: &[&str] = &[
    "sts:AssumeRole",
    "sts:AssumeRoleWithSAML",
    "sts:AssumeRoleWithWebIdentity",
];

const CREDENTIAL_REPORT_DATE_COLUMNS: &[&str] = &[
    "password_last_used",
    "access_key_1_last_used_date",
    "access_key_2_last_used_date",
];

/// A managed or inline policy's statements, with the name a person knows it by.
#[derive(Debug, Clone)]
pub struct IamPolicy {
    /// Policy name (`"AmazonS3ReadOnlyAccess"` or `"inline policy data-reader"`).
    pub name: String,
    /// Parsed statements.
    pub statements: Vec<Map<String, Value>>,
}

/// IAM identity kind (`user` or `role`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IamIdentityKind {
    /// An IAM user.
    User,
    /// An IAM role.
    Role,
}

/// An IAM user or role with all policies that apply to it.
#[derive(Debug, Clone)]
pub struct IamIdentity {
    /// User or role.
    pub kind: IamIdentityKind,
    /// Full ARN.
    pub arn: String,
    /// Short name.
    pub name: String,
    /// IAM path (e.g. `"/"` or `"/aws-service-role/..."`).
    pub path: String,
    /// Creation timestamp.
    pub created_at: Option<DateTime<Utc>>,
    /// Every policy that applies: inline, attached, and (for users) group policies.
    pub policies: Vec<(IamPolicy, String)>,
    /// Permissions boundary: `None` = no boundary; `Some(None)` = unreadable boundary;
    /// `Some(Some(stmts))` = parsed boundary statements.
    pub boundary: Option<Option<Vec<Map<String, Value>>>>,
    /// A role's trust policy statements.
    pub trust_statements: Vec<Map<String, Value>>,
    /// Last use timestamp recorded by IAM.
    pub last_used_at: Option<DateTime<Utc>>,
    /// Role with no recorded use and older than [`UNUSED_ACCESS_DAYS`].
    pub has_no_recorded_use: bool,
}

/// Parsed output of `GetAccountAuthorizationDetails` across pages.
#[derive(Debug, Clone)]
pub struct IamAuthorization {
    /// Identities (up to [`MAX_IAM_IDENTITIES`]).
    pub identities: Vec<IamIdentity>,
    /// Attached managed policy ARNs missing from the listing.
    pub unread_policy_arns: Vec<String>,
    /// Whether every page was read and within [`MAX_IAM_IDENTITIES`].
    pub complete: bool,
}

/// A store an IAM identity may reach: a bucket or table ARN.
#[derive(Debug, Clone)]
pub struct IamStoreTarget {
    /// Store kind (`AWS S3 Bucket` or `AWS DynamoDB Table`).
    pub kind: &'static str,
    /// Resource ARN.
    pub arn: String,
}

/// Highest level and policy via which an identity reaches a store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IamReach {
    /// Access level (`Read`, `Write`, `Admin`).
    pub level: &'static str,
    /// Policy source descriptor.
    pub via: String,
    /// Whether the allowing statement or boundary has conditions.
    pub is_conditional: bool,
}

/// A user's last-use summary parsed from the account credential report CSV.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CredentialReportUse {
    /// Newest of password and access key last-used dates.
    pub last_used_at: Option<DateTime<Utc>>,
    /// Never used and created longer than [`UNUSED_ACCESS_DAYS`] ago.
    pub has_no_recorded_use: bool,
}

/// External principal permitted to assume a role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IamExternalTruster {
    /// Principal string (`"*"` or account/ARN).
    pub principal: String,
    /// Display name, if any.
    pub principal_name: Option<String>,
    /// Canonical `DataStorePrincipalType` string.
    pub principal_type: &'static str,
    /// Whether anyone in any AWS account may assume the role.
    pub is_public: bool,
}

/// IAM access entries computed for one store.
#[derive(Debug, Clone, Default)]
pub struct IamStoreAccess {
    /// Entries kept (up to [`MAX_IAM_ENTRIES_PER_STORE`]).
    pub entries: Vec<AccessEntry>,
    /// Count omitted past [`MAX_IAM_ENTRIES_PER_STORE`].
    pub left_out: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResourceShape {
    Bucket,
    Object,
    Table,
}

struct ActionSample {
    action: &'static str,
    shape: ResourceShape,
}

struct LevelSamples {
    level: &'static str,
    samples: &'static [ActionSample],
}

const S3_LEVELS: &[LevelSamples] = &[
    LevelSamples {
        level: level::ADMIN,
        samples: &[
            ActionSample {
                action: "s3:PutBucketPolicy",
                shape: ResourceShape::Bucket,
            },
            ActionSample {
                action: "s3:PutBucketAcl",
                shape: ResourceShape::Bucket,
            },
            ActionSample {
                action: "s3:DeleteBucket",
                shape: ResourceShape::Bucket,
            },
        ],
    },
    LevelSamples {
        level: level::WRITE,
        samples: &[
            ActionSample {
                action: "s3:PutObject",
                shape: ResourceShape::Object,
            },
            ActionSample {
                action: "s3:DeleteObject",
                shape: ResourceShape::Object,
            },
        ],
    },
    LevelSamples {
        level: level::READ,
        samples: &[ActionSample {
            action: "s3:GetObject",
            shape: ResourceShape::Object,
        }],
    },
];

const DYNAMO_LEVELS: &[LevelSamples] = &[
    LevelSamples {
        level: level::ADMIN,
        samples: &[
            ActionSample {
                action: "dynamodb:DeleteTable",
                shape: ResourceShape::Table,
            },
            ActionSample {
                action: "dynamodb:UpdateTable",
                shape: ResourceShape::Table,
            },
        ],
    },
    LevelSamples {
        level: level::WRITE,
        samples: &[
            ActionSample {
                action: "dynamodb:PutItem",
                shape: ResourceShape::Table,
            },
            ActionSample {
                action: "dynamodb:UpdateItem",
                shape: ResourceShape::Table,
            },
            ActionSample {
                action: "dynamodb:DeleteItem",
                shape: ResourceShape::Table,
            },
        ],
    },
    LevelSamples {
        level: level::READ,
        samples: &[
            ActionSample {
                action: "dynamodb:GetItem",
                shape: ResourceShape::Table,
            },
            ActionSample {
                action: "dynamodb:Query",
                shape: ResourceShape::Table,
            },
            ActionSample {
                action: "dynamodb:Scan",
                shape: ResourceShape::Table,
            },
        ],
    },
];

fn levels_for_kind(store_kind: &str) -> Option<&'static [LevelSamples]> {
    match store_kind {
        kind::AWS_S3_BUCKET => Some(S3_LEVELS),
        kind::AWS_DYNAMODB_TABLE => Some(DYNAMO_LEVELS),
        _ => None,
    }
}

/// Decodes a URL-encoded JSON IAM policy document.
pub fn decode_policy_document(text: &str) -> Option<Map<String, Value>> {
    let raw = text.trim();
    if raw.is_empty() {
        return None;
    }
    let decoded = percent_decode_str(raw)
        .decode_utf8()
        .map(std::borrow::Cow::into_owned)
        .unwrap_or_else(|_| raw.to_string());
    serde_json::from_str::<Value>(&decoded)
        .ok()
        .and_then(|v| v.as_object().cloned())
}

/// Extracts statement objects from a policy document (`Statement` can be an object or array).
pub fn statements_of(document: Option<&Map<String, Value>>) -> Vec<Map<String, Value>> {
    let Some(doc) = document else {
        return Vec::new();
    };
    let Some(raw) = doc.get("Statement") else {
        return Vec::new();
    };
    let list: Vec<&Value> = match raw {
        Value::Array(items) => items.iter().collect(),
        other => vec![other],
    };
    list.into_iter()
        .filter_map(|v| v.as_object().filter(|m| !m.is_empty()).cloned())
        .collect()
}

/// A managed policy's ARN shortened to its name (`.../ReadOnlyAccess` -> `ReadOnlyAccess`).
pub fn managed_policy_name(arn: &str) -> String {
    arn.rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(arn)
        .to_string()
}

fn child(block: &str, tag: &str) -> String {
    read_children(block, tag)
        .into_iter()
        .next()
        .unwrap_or_default()
}

fn members(block: &str, list_tag: &str) -> Vec<String> {
    let inner = child(block, list_tag);
    read_children(&inner, "member")
}

fn read_date(text: &str) -> Option<DateTime<Utc>> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(trimmed)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

fn inline_policies(block: &str, list_tag: &str) -> Vec<IamPolicy> {
    members(block, list_tag)
        .into_iter()
        .map(|member| {
            let name = child(&member, "PolicyName");
            let doc = decode_policy_document(&child(&member, "PolicyDocument"));
            IamPolicy {
                name: format!(
                    "{INLINE_POLICY_PREFIX}{}",
                    if name.is_empty() { "(unnamed)" } else { &name }
                ),
                statements: statements_of(doc.as_ref()),
            }
        })
        .collect()
}

fn attached_policy_arns(block: &str) -> Vec<String> {
    members(block, "AttachedManagedPolicies")
        .into_iter()
        .map(|member| child(&member, "PolicyArn"))
        .filter(|arn| !arn.is_empty())
        .collect()
}

struct RawGroup {
    name: String,
    inline: Vec<IamPolicy>,
    attached: Vec<String>,
}

struct RawIdentity {
    kind: IamIdentityKind,
    arn: String,
    name: String,
    path: String,
    created_at: Option<DateTime<Utc>>,
    inline: Vec<IamPolicy>,
    attached: Vec<String>,
    groups: Vec<String>,
    boundary_arn: String,
    trust: Vec<Map<String, Value>>,
    last_used_at: Option<DateTime<Utc>>,
}

/// Parses every XML page returned by `GetAccountAuthorizationDetails`.
pub fn read_authorization_details(
    pages: &[String],
    now: DateTime<Utc>,
    complete: bool,
) -> IamAuthorization {
    let mut groups: HashMap<String, RawGroup> = HashMap::new();
    let mut raw: Vec<RawIdentity> = Vec::new();
    let mut documents: HashMap<String, IamPolicy> = HashMap::new();

    for page in pages {
        let resp = child(page, "GetAccountAuthorizationDetailsResponse");
        let container = if resp.is_empty() {
            page.as_str()
        } else {
            resp.as_str()
        };
        let result = child(container, "GetAccountAuthorizationDetailsResult");

        for member in members(&result, "GroupDetailList") {
            let name = child(&member, "GroupName");
            if !name.is_empty() {
                groups.insert(
                    name.clone(),
                    RawGroup {
                        name,
                        inline: inline_policies(&member, "GroupPolicyList"),
                        attached: attached_policy_arns(&member),
                    },
                );
            }
        }

        for member in members(&result, "UserDetailList") {
            let arn = child(&member, "Arn");
            if arn.is_empty() {
                continue;
            }
            let user_name = child(&member, "UserName");
            let path = child(&member, "Path");
            let boundary_block = child(&member, "PermissionsBoundary");
            raw.push(RawIdentity {
                kind: IamIdentityKind::User,
                name: if user_name.is_empty() {
                    managed_policy_name(&arn)
                } else {
                    user_name
                },
                arn,
                path: if path.is_empty() {
                    "/".to_string()
                } else {
                    path
                },
                created_at: read_date(&child(&member, "CreateDate")),
                inline: inline_policies(&member, "UserPolicyList"),
                attached: attached_policy_arns(&member),
                groups: members(&member, "GroupList")
                    .into_iter()
                    .filter(|g| !g.is_empty())
                    .collect(),
                boundary_arn: child(&boundary_block, "PermissionsBoundaryArn"),
                trust: Vec::new(),
                last_used_at: None,
            });
        }

        for member in members(&result, "RoleDetailList") {
            let arn = child(&member, "Arn");
            if arn.is_empty() {
                continue;
            }
            let role_name = child(&member, "RoleName");
            let path = child(&member, "Path");
            let boundary_block = child(&member, "PermissionsBoundary");
            let last_used_block = child(&member, "RoleLastUsed");
            let trust_doc = decode_policy_document(&child(&member, "AssumeRolePolicyDocument"));
            raw.push(RawIdentity {
                kind: IamIdentityKind::Role,
                name: if role_name.is_empty() {
                    managed_policy_name(&arn)
                } else {
                    role_name
                },
                arn,
                path: if path.is_empty() {
                    "/".to_string()
                } else {
                    path
                },
                created_at: read_date(&child(&member, "CreateDate")),
                inline: inline_policies(&member, "RolePolicyList"),
                attached: attached_policy_arns(&member),
                groups: Vec::new(),
                boundary_arn: child(&boundary_block, "PermissionsBoundaryArn"),
                trust: statements_of(trust_doc.as_ref()),
                last_used_at: read_date(&child(&last_used_block, "LastUsedDate")),
            });
        }

        for member in members(&result, "Policies") {
            let arn = child(&member, "Arn");
            if arn.is_empty() {
                continue;
            }
            let default_version = child(&member, "DefaultVersionId");
            let versions = members(&member, "PolicyVersionList");
            let chosen = versions
                .into_iter()
                .find(|cand| {
                    child(cand, "IsDefaultVersion").eq_ignore_ascii_case("true")
                        || (!default_version.is_empty()
                            && child(cand, "VersionId") == default_version)
                })
                .unwrap_or_default();
            let policy_name = child(&member, "PolicyName");
            // One without a document to read counts as one the listing does not hold.
            let Some(doc) = decode_policy_document(&child(&chosen, "Document")) else {
                continue;
            };
            documents.insert(
                arn.clone(),
                IamPolicy {
                    name: if policy_name.is_empty() {
                        managed_policy_name(&arn)
                    } else {
                        policy_name
                    },
                    statements: statements_of(Some(&doc)),
                },
            );
        }
    }

    let mut unread: BTreeSet<String> = BTreeSet::new();
    let unused_before = now - Duration::days(UNUSED_ACCESS_DAYS);
    let total_raw = raw.len();
    let mut identities = Vec::new();

    for identity in raw.into_iter().take(MAX_IAM_IDENTITIES) {
        let mut policies: Vec<(IamPolicy, String)> = Vec::new();

        for policy in identity.inline {
            let via = policy.name.clone();
            policies.push((policy, via));
        }

        for arn in identity.attached {
            if let Some(policy) = documents.get(&arn) {
                policies.push((policy.clone(), policy.name.clone()));
            } else {
                unread.insert(arn);
            }
        }

        for group_name in identity.groups {
            let Some(group) = groups.get(&group_name) else {
                continue;
            };
            for policy in &group.inline {
                let via = format!(
                    "{GROUP_PREFIX}{}{GROUP_SEPARATOR}{}",
                    group.name, policy.name
                );
                policies.push((policy.clone(), via));
            }
            for arn in &group.attached {
                if let Some(policy) = documents.get(arn) {
                    let via = format!(
                        "{GROUP_PREFIX}{}{GROUP_SEPARATOR}{}",
                        group.name, policy.name
                    );
                    policies.push((policy.clone(), via));
                } else {
                    unread.insert(arn.clone());
                }
            }
        }

        let boundary = if identity.boundary_arn.is_empty() {
            None
        } else if let Some(policy) = documents.get(&identity.boundary_arn) {
            Some(Some(policy.statements.clone()))
        } else {
            unread.insert(identity.boundary_arn.clone());
            Some(None)
        };

        let has_no_recorded_use = identity.kind == IamIdentityKind::Role
            && identity.last_used_at.is_none()
            && identity
                .created_at
                .is_some_and(|created| created < unused_before);

        identities.push(IamIdentity {
            kind: identity.kind,
            arn: identity.arn,
            name: identity.name,
            path: identity.path,
            created_at: identity.created_at,
            policies,
            boundary,
            trust_statements: identity.trust,
            last_used_at: identity.last_used_at,
            has_no_recorded_use,
        });
    }

    IamAuthorization {
        identities,
        unread_policy_arns: unread.into_iter().collect(),
        complete: complete && total_raw <= MAX_IAM_IDENTITIES,
    }
}

/// Parses an AWS IAM credential report CSV into per-user last-use records keyed by ARN.
pub fn read_credential_report(
    csv: &str,
    now: DateTime<Utc>,
) -> HashMap<String, CredentialReportUse> {
    let mut uses = HashMap::new();
    let lines: Vec<&str> = csv
        .split('\n')
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.len() < 2 {
        return uses;
    }
    let header: Vec<&str> = lines[0].split(',').collect();
    let column = |name: &str| header.iter().position(|col| *col == name);
    let Some(arn_col) = column("arn") else {
        return uses;
    };
    let created_col = column("user_creation_time");
    let date_cols: Vec<usize> = CREDENTIAL_REPORT_DATE_COLUMNS
        .iter()
        .filter_map(|name| column(name))
        .collect();
    let unused_before = now - Duration::days(UNUSED_ACCESS_DAYS);

    for line in lines.iter().skip(1).take(MAX_IAM_IDENTITIES) {
        let cells: Vec<&str> = line.split(',').collect();
        let arn = cells.get(arn_col).copied().unwrap_or("");
        if arn.is_empty() || arn.ends_with(":root") {
            continue;
        }
        let mut newest: Option<DateTime<Utc>> = None;
        for &idx in &date_cols {
            if let Some(date) = cells.get(idx).and_then(|c| read_date(c)) {
                if newest.is_none_or(|prev| date > prev) {
                    newest = Some(date);
                }
            }
        }
        let created = created_col.and_then(|idx| cells.get(idx).and_then(|c| read_date(c)));
        uses.insert(
            arn.to_string(),
            CredentialReportUse {
                last_used_at: newest,
                has_no_recorded_use: newest.is_none()
                    && created.is_some_and(|dt| dt < unused_before),
            },
        );
    }

    uses
}

/// Whether some value starting with `prefix` matches `pattern`.
pub fn wildcard_matches_some_extension(pattern: &str, prefix: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let v: Vec<char> = prefix.to_lowercase().chars().collect();
    let mut pi: usize = 0;
    let mut vi: usize = 0;
    let mut star: Option<usize> = None;
    let mut mark: usize = 0;

    while vi < v.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == v[vi]) {
            pi += 1;
            vi += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = vi;
            pi += 1;
        } else if let Some(star_idx) = star {
            pi = star_idx + 1;
            mark += 1;
            vi = mark;
        } else {
            return false;
        }
    }
    true
}

/// Whether `pattern` matches every value starting with `prefix`.
pub fn wildcard_covers_every_extension(pattern: &str, prefix: &str) -> bool {
    pattern.ends_with('*') && wildcard_matches(pattern, prefix)
}

struct CallResource {
    shape: ResourceShape,
    arn: String,
}

fn resource_for(target: &IamStoreTarget, shape: ResourceShape) -> CallResource {
    if shape == ResourceShape::Object {
        CallResource {
            shape,
            arn: format!("{}/", target.arn),
        }
    } else {
        CallResource {
            shape,
            arn: target.arn.clone(),
        }
    }
}

fn covers_resource(statement: &Map<String, Value>, resource: &CallResource, whole: bool) -> bool {
    let resources = policy_values(statement.get("Resource"));
    let not_resources = policy_values(statement.get("NotResource"));

    if !resources.is_empty() {
        return resources.iter().any(|pattern| {
            if resource.shape != ResourceShape::Object {
                wildcard_matches(pattern, &resource.arn)
            } else if whole {
                wildcard_covers_every_extension(pattern, &resource.arn)
            } else {
                wildcard_matches_some_extension(pattern, &resource.arn)
            }
        });
    }
    if !not_resources.is_empty() {
        return !not_resources.iter().any(|pattern| {
            if resource.shape != ResourceShape::Object {
                wildcard_matches(pattern, &resource.arn)
            } else if whole {
                wildcard_matches_some_extension(pattern, &resource.arn)
            } else {
                wildcard_covers_every_extension(pattern, &resource.arn)
            }
        });
    }
    false
}

fn covers_action(statement: &Map<String, Value>, action: &str) -> bool {
    let actions = policy_values(statement.get("Action"));
    let not_actions = policy_values(statement.get("NotAction"));

    if !actions.is_empty() {
        return actions
            .iter()
            .any(|pattern| wildcard_matches(pattern, action));
    }
    if !not_actions.is_empty() {
        return !not_actions
            .iter()
            .any(|pattern| wildcard_matches(pattern, action));
    }
    false
}

fn effect_of(statement: &Map<String, Value>) -> String {
    statement
        .get("Effect")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_lowercase())
        .unwrap_or_default()
}

fn has_conditions(statement: &Map<String, Value>) -> bool {
    statement
        .get("Condition")
        .and_then(Value::as_object)
        .is_some_and(|c| !c.is_empty())
}

fn is_denied(statements: &[Map<String, Value>], action: &str, resource: &CallResource) -> bool {
    statements.iter().any(|stmt| {
        effect_of(stmt) == "deny"
            && !has_conditions(stmt)
            && covers_action(stmt, action)
            && covers_resource(stmt, resource, true)
    })
}

fn allowing<'a>(
    statements: &'a [Map<String, Value>],
    action: &str,
    resource: &CallResource,
) -> Option<&'a Map<String, Value>> {
    let mut conditional: Option<&'a Map<String, Value>> = None;
    for stmt in statements {
        if effect_of(stmt) != "allow"
            || !covers_action(stmt, action)
            || !covers_resource(stmt, resource, false)
        {
            continue;
        }
        if !has_conditions(stmt) {
            return Some(stmt);
        }
        if conditional.is_none() {
            conditional = Some(stmt);
        }
    }
    conditional
}

/// An identity pre-indexed for fast evaluation against many stores.
#[derive(Debug)]
pub struct PreparedIamIdentity<'a> {
    /// Underlying identity.
    pub identity: &'a IamIdentity,
    /// Flattened statements across all policies.
    pub statements: Vec<&'a Map<String, Value>>,
    /// Store kinds any `Allow` statement can reach.
    pub reachable_kinds: HashSet<&'static str>,
}

/// Pre-indexes an identity's policies across reachable store kinds.
pub fn prepare_iam_identity(identity: &IamIdentity) -> PreparedIamIdentity<'_> {
    let statements: Vec<&Map<String, Value>> = identity
        .policies
        .iter()
        .flat_map(|(policy, _)| policy.statements.iter())
        .collect();
    let mut reachable_kinds = HashSet::new();

    for &store_kind in IAM_READ_STORE_KINDS {
        let Some(levels) = levels_for_kind(store_kind) else {
            continue;
        };
        let reaches = levels.iter().any(|lvl| {
            lvl.samples.iter().any(|sample| {
                statements
                    .iter()
                    .any(|stmt| effect_of(stmt) == "allow" && covers_action(stmt, sample.action))
            })
        });
        if reaches {
            reachable_kinds.insert(store_kind);
        }
    }

    PreparedIamIdentity {
        identity,
        statements,
        reachable_kinds,
    }
}

fn is_denied_refs(
    statements: &[&Map<String, Value>],
    action: &str,
    resource: &CallResource,
) -> bool {
    statements.iter().any(|stmt| {
        effect_of(stmt) == "deny"
            && !has_conditions(stmt)
            && covers_action(stmt, action)
            && covers_resource(stmt, resource, true)
    })
}

/// Evaluates the highest level a prepared identity can reach on `target`.
pub fn evaluate_identity_reach(
    prepared: &PreparedIamIdentity<'_>,
    target: &IamStoreTarget,
) -> Option<IamReach> {
    let levels = levels_for_kind(target.kind)?;
    if !prepared.reachable_kinds.contains(target.kind) {
        return None;
    }
    let who = prepared.identity;

    for lvl in levels {
        let mut best: Option<IamReach> = None;
        for sample in lvl.samples {
            let resource = resource_for(target, sample.shape);
            if is_denied_refs(&prepared.statements, sample.action, &resource) {
                continue;
            }

            let boundary_conditional = match &who.boundary {
                None => false,
                Some(None) => true,
                Some(Some(boundary_stmts)) => {
                    if is_denied(boundary_stmts, sample.action, &resource) {
                        continue;
                    }
                    let Some(bounded) = allowing(boundary_stmts, sample.action, &resource) else {
                        continue;
                    };
                    has_conditions(bounded)
                }
            };

            for (policy, via) in &who.policies {
                let Some(stmt) = allowing(&policy.statements, sample.action, &resource) else {
                    continue;
                };
                let reach = IamReach {
                    level: lvl.level,
                    via: via.clone(),
                    is_conditional: has_conditions(stmt) || boundary_conditional,
                };
                if !reach.is_conditional {
                    return Some(reach);
                }
                if best.is_none() {
                    best = Some(reach);
                }
            }
        }
        if best.is_some() {
            return best;
        }
    }
    None
}

/// Principals outside the connected accounts that may assume `identity`.
pub fn read_external_trusters(
    identity: &IamIdentity,
    is_internal_account: impl Fn(&str) -> bool,
) -> Vec<IamExternalTruster> {
    let mut trusters: BTreeMap<String, IamExternalTruster> = BTreeMap::new();
    for stmt in &identity.trust_statements {
        if effect_of(stmt) != "allow"
            || !ASSUME_ROLE_ACTIONS
                .iter()
                .any(|action| covers_action(stmt, action))
        {
            continue;
        }
        let restricted = stmt
            .get("Condition")
            .and_then(Value::as_object)
            .is_some_and(has_restricting_condition);
        for principal in read_principals(stmt) {
            if principal.kind == PolicyPrincipalKind::Public {
                if !restricted {
                    trusters.insert(
                        "*".to_string(),
                        IamExternalTruster {
                            principal: "*".to_string(),
                            principal_name: Some("Any AWS account".to_string()),
                            principal_type: principal_type::PUBLIC,
                            is_public: true,
                        },
                    );
                }
                continue;
            }
            if principal.kind != PolicyPrincipalKind::Aws {
                continue;
            }
            let described = describe_principal(&principal);
            if described.account_id.is_empty()
                || !is_account_id(&described.account_id)
                || is_internal_account(&described.account_id)
            {
                continue;
            }
            trusters.insert(
                described.principal.clone(),
                IamExternalTruster {
                    principal: described.principal,
                    principal_name: described.principal_name,
                    principal_type: described.principal_type,
                    is_public: false,
                },
            );
        }
    }
    trusters.into_values().collect()
}

/// Whether `identity` is an AWS service-linked role (`/aws-service-role/`).
pub fn is_service_linked_role(identity: &IamIdentity) -> bool {
    identity.kind == IamIdentityKind::Role
        && identity
            .path
            .to_lowercase()
            .starts_with("/aws-service-role/")
}

fn clamp_via(text: &str) -> String {
    if text.chars().count() > MAX_VIA_LENGTH {
        let prefix: String = text.chars().take(MAX_VIA_LENGTH - 3).collect();
        format!("{prefix}...")
    } else {
        text.to_string()
    }
}

fn describe_policy_name(name: &str) -> String {
    if let Some(rest) = name.strip_prefix(INLINE_POLICY_PREFIX) {
        format!("inline IAM policy {rest}")
    } else {
        format!("IAM policy {name}")
    }
}

fn describe_via(reach: &IamReach, is_in_sentence: bool) -> String {
    let base = if let Some(sep_at) = reach.via.find(GROUP_SEPARATOR) {
        if reach.via.starts_with(GROUP_PREFIX) && sep_at > GROUP_PREFIX.len() {
            format!(
                "{}{GROUP_SEPARATOR}{}",
                &reach.via[..sep_at],
                describe_policy_name(&reach.via[sep_at + GROUP_SEPARATOR.len()..])
            )
        } else {
            describe_policy_name(&reach.via)
        }
    } else {
        describe_policy_name(&reach.via)
    };
    let text = if reach.is_conditional {
        format!("{base}, with conditions")
    } else {
        base
    };
    if is_in_sentence {
        clamp_via(&text)
    } else {
        let mut chars = text.chars();
        let cap = match chars.next() {
            Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
            None => String::new(),
        };
        clamp_via(&cap)
    }
}

fn level_rank(access_level: &str) -> u8 {
    match access_level {
        level::ADMIN => 3,
        level::WRITE => 2,
        _ => 1,
    }
}

/// Computes IAM access entries for each store ARN in `targets`.
pub fn build_iam_access_entries(
    authorization: &IamAuthorization,
    targets: &[IamStoreTarget],
    is_internal_account: impl Fn(&str) -> bool,
    user_uses: Option<&HashMap<String, CredentialReportUse>>,
    now: DateTime<Utc>,
) -> HashMap<String, IamStoreAccess> {
    let mut by_target = HashMap::new();
    let candidates: Vec<PreparedIamIdentity<'_>> = authorization
        .identities
        .iter()
        .filter(|id| !is_service_linked_role(id) && !id.policies.is_empty())
        .map(prepare_iam_identity)
        .filter(|prep| !prep.reachable_kinds.is_empty())
        .collect();

    let mut trusters_of: HashMap<&str, Vec<IamExternalTruster>> = HashMap::new();
    for prep in &candidates {
        if prep.identity.kind == IamIdentityKind::Role {
            trusters_of.insert(
                prep.identity.arn.as_str(),
                read_external_trusters(prep.identity, &is_internal_account),
            );
        }
    }

    for target in targets {
        let mut entries: Vec<AccessEntry> = Vec::new();
        for prep in &candidates {
            let identity = prep.identity;
            let Some(reach) = evaluate_identity_reach(prep, target) else {
                continue;
            };
            let user_use = if identity.kind == IamIdentityKind::User {
                user_uses.and_then(|map| map.get(&identity.arn))
            } else {
                None
            };
            let last_used_at = if identity.kind == IamIdentityKind::User {
                user_use.and_then(|u| u.last_used_at)
            } else {
                identity.last_used_at
            };
            let has_no_recorded_use = if identity.kind == IamIdentityKind::User {
                user_use.is_some_and(|u| u.has_no_recorded_use)
            } else {
                identity.has_no_recorded_use
            };
            let is_unused = match last_used_at {
                Some(ts) => is_access_unused(ts, now),
                None => has_no_recorded_use,
            };

            entries.push(AccessEntry {
                principal: identity.arn.clone(),
                principal_name: Some(identity.name.clone()),
                principal_type: if identity.kind == IamIdentityKind::User {
                    principal_type::USER.to_string()
                } else {
                    principal_type::ROLE.to_string()
                },
                access_level: reach.level.to_string(),
                granted_via: describe_via(&reach, false),
                is_external: false,
                is_public: false,
                last_used_at,
                is_unused,
            });

            if let Some(trusters) = trusters_of.get(identity.arn.as_str()) {
                for truster in trusters {
                    entries.push(AccessEntry {
                        principal: truster.principal.clone(),
                        principal_name: truster.principal_name.clone(),
                        principal_type: truster.principal_type.to_string(),
                        access_level: reach.level.to_string(),
                        granted_via: clamp_via(&format!(
                            "Can assume role {}: {}",
                            identity.name,
                            describe_via(&reach, true)
                        )),
                        is_external: true,
                        is_public: truster.is_public,
                        last_used_at: None,
                        is_unused: false,
                    });
                }
            }
        }

        entries.sort_by(|a, b| {
            b.is_public
                .cmp(&a.is_public)
                .then_with(|| b.is_external.cmp(&a.is_external))
                .then_with(|| level_rank(&b.access_level).cmp(&level_rank(&a.access_level)))
                .then_with(|| {
                    let an = a.principal_name.as_deref().unwrap_or(&a.principal);
                    let bn = b.principal_name.as_deref().unwrap_or(&b.principal);
                    an.to_lowercase()
                        .cmp(&bn.to_lowercase())
                        .then_with(|| an.cmp(bn))
                })
        });

        let left_out = entries.len().saturating_sub(MAX_IAM_ENTRIES_PER_STORE);
        entries.truncate(MAX_IAM_ENTRIES_PER_STORE);
        by_target.insert(target.arn.clone(), IamStoreAccess { entries, left_out });
    }

    by_target
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_authorization_details_and_evaluates_reach_and_external_trust() {
        let now = DateTime::parse_from_rfc3339("2026-06-01T00:00:00Z")
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_default();
        let xml = r#"<GetAccountAuthorizationDetailsResponse>
            <GetAccountAuthorizationDetailsResult>
                <RoleDetailList>
                    <member>
                        <Arn>arn:aws:iam::111122223333:role/exporter</Arn>
                        <RoleName>exporter</RoleName>
                        <Path>/</Path>
                        <CreateDate>2025-01-01T00:00:00Z</CreateDate>
                        <AssumeRolePolicyDocument>%7B%22Statement%22%3A%5B%7B%22Effect%22%3A%22Allow%22%2C%22Principal%22%3A%7B%22AWS%22%3A%22999988887777%22%7D%2C%22Action%22%3A%22sts%3AAssumeRole%22%7D%5D%7D</AssumeRolePolicyDocument>
                        <AttachedManagedPolicies>
                            <member><PolicyArn>arn:aws:iam::aws:policy/AmazonS3ReadOnlyAccess</PolicyArn></member>
                        </AttachedManagedPolicies>
                    </member>
                </RoleDetailList>
                <Policies>
                    <member>
                        <Arn>arn:aws:iam::aws:policy/AmazonS3ReadOnlyAccess</Arn>
                        <PolicyName>AmazonS3ReadOnlyAccess</PolicyName>
                        <DefaultVersionId>v1</DefaultVersionId>
                        <PolicyVersionList>
                            <member>
                                <VersionId>v1</VersionId>
                                <IsDefaultVersion>true</IsDefaultVersion>
                                <Document>%7B%22Statement%22%3A%5B%7B%22Effect%22%3A%22Allow%22%2C%22Action%22%3A%22s3%3AGet*%22%2C%22Resource%22%3A%22*%22%7D%5D%7D</Document>
                            </member>
                        </PolicyVersionList>
                    </member>
                </Policies>
            </GetAccountAuthorizationDetailsResult>
        </GetAccountAuthorizationDetailsResponse>"#;

        let auth = read_authorization_details(&[xml.to_string()], now, true);
        assert!(auth.complete);
        assert_eq!(auth.identities.len(), 1);
        assert!(auth.identities[0].has_no_recorded_use);

        let targets = vec![IamStoreTarget {
            kind: kind::AWS_S3_BUCKET,
            arn: "arn:aws:s3:::orders".to_string(),
        }];
        let map = build_iam_access_entries(&auth, &targets, |acc| acc == "111122223333", None, now);
        let access = map.get("arn:aws:s3:::orders").cloned().unwrap_or_default();
        assert_eq!(access.entries.len(), 2);
        // External truster sorts first.
        assert!(access.entries[0].is_external);
        assert_eq!(access.entries[0].principal, "999988887777");
        assert_eq!(
            access.entries[0].granted_via,
            "Can assume role exporter: IAM policy AmazonS3ReadOnlyAccess"
        );
        // Role itself sorts second and is unused.
        assert!(!access.entries[1].is_external);
        assert!(access.entries[1].is_unused);
        assert_eq!(
            access.entries[1].granted_via,
            "IAM policy AmazonS3ReadOnlyAccess"
        );
    }

    #[test]
    fn reads_credential_report_and_marks_stale_users_unused() {
        let now = DateTime::parse_from_rfc3339("2026-06-01T00:00:00Z")
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_default();
        let csv = "\
user,arn,user_creation_time,password_last_used,access_key_1_last_used_date,access_key_2_last_used_date
<root_account>,arn:aws:iam::111122223333:root,2020-01-01T00:00:00Z,2026-05-01T00:00:00Z,N/A,N/A
alice,arn:aws:iam::111122223333:user/alice,2024-01-01T00:00:00Z,2026-05-20T00:00:00Z,2026-01-01T00:00:00Z,N/A
dormant,arn:aws:iam::111122223333:user/dormant,2024-01-01T00:00:00Z,no_information,N/A,N/A
";
        let uses = read_credential_report(csv, now);
        assert!(!uses.contains_key("arn:aws:iam::111122223333:root"));
        let alice = uses.get("arn:aws:iam::111122223333:user/alice");
        assert!(alice.is_some_and(|u| u.last_used_at.is_some() && !u.has_no_recorded_use));
        let dormant = uses.get("arn:aws:iam::111122223333:user/dormant");
        assert!(dormant.is_some_and(|u| u.last_used_at.is_none() && u.has_no_recorded_use));
        assert!(read_credential_report("only-header\n", now).is_empty());
        assert!(read_credential_report("user,foo\na,b\n", now).is_empty());
    }

    #[test]
    fn covers_groups_boundaries_not_action_not_resource_wildcards_public_trust_and_dynamodb() {
        let now = DateTime::parse_from_rfc3339("2026-06-01T00:00:00Z")
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_default();

        // Decode & statement edge cases
        assert!(decode_policy_document("   ").is_none());
        assert!(statements_of(None).is_empty());
        let single_stmt = decode_policy_document(
            r#"{"Statement":{"Effect":"Allow","Action":"s3:GetObject","Resource":"*"}}"#,
        );
        assert_eq!(statements_of(single_stmt.as_ref()).len(), 1);

        // Wildcard edge cases (backtracking, ?, prefix extension, cover every extension)
        assert!(wildcard_matches_some_extension(
            "arn:aws:s3:::bkt/a*c/foo",
            "arn:aws:s3:::bkt/a"
        ));
        assert!(wildcard_matches_some_extension(
            "arn:aws:s3:::bkt/?bc*",
            "arn:aws:s3:::bkt/xbc"
        ));
        assert!(!wildcard_matches_some_extension(
            "arn:aws:s3:::other/*",
            "arn:aws:s3:::bkt/"
        ));
        assert!(wildcard_covers_every_extension(
            "arn:aws:s3:::bkt/*",
            "arn:aws:s3:::bkt/"
        ));
        assert!(!wildcard_covers_every_extension(
            "arn:aws:s3:::bkt/exact",
            "arn:aws:s3:::bkt/"
        ));

        // clamp_via & describe_via variants
        let long_name = format!("{INLINE_POLICY_PREFIX}{}", "x".repeat(MAX_VIA_LENGTH + 20));
        let via_long = IamReach {
            level: level::READ,
            via: long_name,
            is_conditional: true,
        };
        assert!(describe_via(&via_long, false).ends_with("..."));
        assert!(describe_via(&via_long, true).starts_with("inline IAM policy"));
        let via_grp = IamReach {
            level: level::WRITE,
            via: format!("group devs: {INLINE_POLICY_PREFIX}my-pol"),
            is_conditional: false,
        };
        assert_eq!(
            describe_via(&via_grp, false),
            "Group devs: inline IAM policy my-pol"
        );
        let via_other_colon = IamReach {
            level: level::ADMIN,
            via: "weird: name".to_string(),
            is_conditional: false,
        };
        assert!(describe_via(&via_other_colon, false).contains("IAM policy weird: name"));

        // XML covering: Group (inline + attached + missing attached), User with boundary (present & missing),
        // Role with public trust (*), Service-linked role skipped, NotAction & NotResource, Explicit Deny,
        // Conditional allow, DynamoDB access
        let long_inline = "%7B%22Statement%22%3A%5B%7B%22Effect%22%3A%22Allow%22%2C%22NotAction%22%3A%22ec2%3A*%22%2C%22NotResource%22%3A%22arn%3Aaws%3As3%3A%3A%3Aexcluded%2F*%22%7D%2C%7B%22Effect%22%3A%22Deny%22%2C%22Action%22%3A%22s3%3APutBucketPolicy%22%2C%22Resource%22%3A%22*%22%7D%5D%7D";
        let cond_boundary = "%7B%22Statement%22%3A%5B%7B%22Effect%22%3A%22Allow%22%2C%22Action%22%3A%22*%22%2C%22Resource%22%3A%22*%22%2C%22Condition%22%3A%7B%22Bool%22%3A%7B%22aws%3ASecureTransport%22%3A%22true%22%7D%7D%7D%2C%7B%22Effect%22%3A%22Deny%22%2C%22Action%22%3A%22s3%3APutObject%22%2C%22Resource%22%3A%22arn%3Aaws%3As3%3A%3A%3Adenied-bkt%2F*%22%7D%5D%7D";
        let dynamo_doc = "%7B%22Statement%22%3A%5B%7B%22Effect%22%3A%22Allow%22%2C%22Action%22%3A%22dynamodb%3A*%22%2C%22Resource%22%3A%22*%22%2C%22Condition%22%3A%7B%22StringEquals%22%3A%7B%22a%22%3A%22b%22%7D%7D%7D%5D%7D";
        let public_trust = "%7B%22Statement%22%3A%5B%7B%22Effect%22%3A%22Allow%22%2C%22Principal%22%3A%22*%22%2C%22Action%22%3A%22sts%3AAssumeRole%22%7D%2C%7B%22Effect%22%3A%22Allow%22%2C%22Principal%22%3A%7B%22Service%22%3A%22ec2.amazonaws.com%22%7D%2C%22Action%22%3A%22sts%3AAssumeRole%22%7D%5D%7D";
        let xml = format!(
            r#"<GetAccountAuthorizationDetailsResult>
                <GroupDetailList>
                    <member>
                        <GroupName>analysts</GroupName>
                        <GroupPolicyList>
                            <member><PolicyName></PolicyName><PolicyDocument>{long_inline}</PolicyDocument></member>
                        </GroupPolicyList>
                        <AttachedManagedPolicies>
                            <member><PolicyArn>arn:aws:iam::111122223333:policy/DynamoCond</PolicyArn></member>
                            <member><PolicyArn>arn:aws:iam::111122223333:policy/MissingGroupPol</PolicyArn></member>
                        </AttachedManagedPolicies>
                    </member>
                </GroupDetailList>
                <UserDetailList>
                    <member>
                        <Arn>arn:aws:iam::111122223333:user/alice</Arn>
                        <CreateDate>2024-01-01T00:00:00Z</CreateDate>
                        <GroupList><member>analysts</member><member>missing-group</member></GroupList>
                        <AttachedManagedPolicies>
                            <member><PolicyArn>arn:aws:iam::111122223333:policy/MissingUserPol</PolicyArn></member>
                        </AttachedManagedPolicies>
                        <PermissionsBoundary><PermissionsBoundaryArn>arn:aws:iam::111122223333:policy/CondBoundary</PermissionsBoundaryArn></PermissionsBoundary>
                    </member>
                    <member>
                        <Arn>arn:aws:iam::111122223333:user/bob</Arn>
                        <UserName>bob</UserName>
                        <Path>/eng/</Path>
                        <UserPolicyList>
                            <member><PolicyName>inline-dynamo</PolicyName><PolicyDocument>{dynamo_doc}</PolicyDocument></member>
                        </UserPolicyList>
                        <PermissionsBoundary><PermissionsBoundaryArn>arn:aws:iam::111122223333:policy/MissingBoundary</PermissionsBoundaryArn></PermissionsBoundary>
                    </member>
                </UserDetailList>
                <RoleDetailList>
                    <member>
                        <Arn>arn:aws:iam::111122223333:role/public-role</Arn>
                        <RoleName>public-role</RoleName>
                        <AssumeRolePolicyDocument>{public_trust}</AssumeRolePolicyDocument>
                        <AttachedManagedPolicies>
                            <member><PolicyArn>arn:aws:iam::111122223333:policy/DynamoCond</PolicyArn></member>
                        </AttachedManagedPolicies>
                        <RoleLastUsed><LastUsedDate>2026-05-15T00:00:00Z</LastUsedDate></RoleLastUsed>
                    </member>
                    <member>
                        <Arn>arn:aws:iam::111122223333:role/aws-service-role/slr</Arn>
                        <RoleName>slr</RoleName>
                        <Path>/aws-service-role/s3.amazonaws.com/</Path>
                        <AttachedManagedPolicies>
                            <member><PolicyArn>arn:aws:iam::111122223333:policy/DynamoCond</PolicyArn></member>
                        </AttachedManagedPolicies>
                    </member>
                </RoleDetailList>
                <Policies>
                    <member>
                        <Arn>arn:aws:iam::111122223333:policy/CondBoundary</Arn>
                        <DefaultVersionId>v1</DefaultVersionId>
                        <PolicyVersionList>
                            <member><VersionId>v1</VersionId><Document>{cond_boundary}</Document></member>
                        </PolicyVersionList>
                    </member>
                    <member>
                        <Arn>arn:aws:iam::111122223333:policy/DynamoCond</Arn>
                        <PolicyName>DynamoCond</PolicyName>
                        <DefaultVersionId>v1</DefaultVersionId>
                        <PolicyVersionList>
                            <member><VersionId>v1</VersionId><IsDefaultVersion>true</IsDefaultVersion><Document>{dynamo_doc}</Document></member>
                        </PolicyVersionList>
                    </member>
                </Policies>
            </GetAccountAuthorizationDetailsResult>"#
        );

        let auth = read_authorization_details(&[xml], now, true);
        assert_eq!(auth.unread_policy_arns.len(), 3);
        let targets = vec![
            IamStoreTarget {
                kind: kind::AWS_S3_BUCKET,
                arn: "arn:aws:s3:::prod-bkt".to_string(),
            },
            IamStoreTarget {
                kind: kind::AWS_S3_BUCKET,
                arn: "arn:aws:s3:::denied-bkt".to_string(),
            },
            IamStoreTarget {
                kind: kind::AWS_DYNAMODB_TABLE,
                arn: "arn:aws:dynamodb:us-east-1:111122223333:table/orders".to_string(),
            },
            IamStoreTarget {
                kind: kind::AWS_RDS_INSTANCE,
                arn: "arn:aws:rds:us-east-1:111122223333:db:unsupported".to_string(),
            },
        ];
        let mut user_uses = HashMap::new();
        user_uses.insert(
            "arn:aws:iam::111122223333:user/alice".to_string(),
            CredentialReportUse {
                last_used_at: Some(now - Duration::days(10)),
                has_no_recorded_use: false,
            },
        );
        let map = build_iam_access_entries(
            &auth,
            &targets,
            |acc| acc == "111122223333",
            Some(&user_uses),
            now,
        );
        // What cannot be read of IAM is told by how its grants begin.
        for entry in map.values().flat_map(|store| &store.entries) {
            assert!(
                IAM_GRANTS
                    .iter()
                    .any(|begins| entry.granted_via.starts_with(begins)),
                "{}",
                entry.granted_via
            );
        }
        let s3_prod = map
            .get("arn:aws:s3:::prod-bkt")
            .cloned()
            .unwrap_or_default();
        assert!(s3_prod
            .entries
            .iter()
            .any(|e| e.principal.ends_with("/alice") && e.granted_via.contains("with conditions")));
        let ddb = map
            .get("arn:aws:dynamodb:us-east-1:111122223333:table/orders")
            .cloned()
            .unwrap_or_default();
        assert!(ddb
            .entries
            .iter()
            .any(|e| e.is_public && e.principal == "*"));
        assert!(ddb.entries.iter().any(|e| e.principal.ends_with("/bob")));
        assert!(!ddb.entries.iter().any(|e| e.principal.ends_with("/slr")));
        assert!(map
            .get("arn:aws:rds:us-east-1:111122223333:db:unsupported")
            .is_some_and(|a| a.entries.is_empty()));
    }
}
