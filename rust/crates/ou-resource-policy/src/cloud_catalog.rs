//! The cloud catalog (Node's `CloudOperationCatalog.ts`): the CLOSED set of operations OneUptime
//! AI may run on an AWS account, an Azure subscription or a Google Cloud project, the grammar
//! that reads a `cloud` argv into exactly one of them, which kinds of resource each one supports,
//! and how each change is undone.
//!
//! `cloud` is no real program and never runs text the model wrote. A command is
//!
//! ```text
//! cloud <operation> [resource] [--flag value | --flag=value]...
//! ```
//!
//! where the resource is the cloud's own id of ONE resource the account's inventory lists: an
//! ARN, an Azure resource ID, or a Google Cloud full resource name
//! (`//run.googleapis.com/projects/p/locations/l/services/s`). There are no free-form `aws`, `az`
//! or `gcloud` calls.
//!
//! Where each operation runs:
//! - the changes run only on the Cloud AI agent in the customer's cloud, which maps each one to
//!   ONE API call it owns, reads the value it is about to replace first and reports it, so the
//!   plan's rollback is exact;
//! - the reads (describe, recent-events, target-health, quota-usage, read-logs) run on the
//!   OneUptime server through the account's read-only connection;
//! - `whoami` runs on the agent: the account it acts in and whether it may change anything, for
//!   "Test connection";
//! - `dry-run <change>` runs on the agent too: it checks one change the way the agent would make
//!   it and reads the value it would replace, then stops before the call that makes it.
//!
//! The grammar is strict, so a flag or value the policy refuses can never hide inside one it
//! allows: the operation is argv[1], spelled exactly; flags are long only (`--count 4` or
//! `--count=4`), each takes a value, `--flag value` never takes a value that starts with "-", and
//! `--flag=` with nothing after it is refused; a flag the operation does not take (or not for
//! this kind of resource), an unknown flag, a flag given twice, a value outside its type or
//! bounds, a missing or extra argument are all refused; "--" ends the flags; the resource must be
//! a well-formed id of the account's cloud, and a change must name a kind of resource the
//! operation supports. The parse yields a canonical argv (operation, resource, flags in catalog
//! order as `--flag value`) that re-parses to itself, so what the agent receives, what a person
//! approves and what the agent runs are one thing.
//!
//! Tiers are set per kind of resource, and three changes always ask a person: fail-over-database,
//! stop-instance and redrive-queue. Everything else is in the never tier: deleting or terminating
//! anything, IAM, security groups and firewall rules, secrets and keys, storage and database
//! contents, instance types, snapshots and restores, purging a queue, a group's minimum or
//! maximum, and anything not here.
//!
//! Pure and total: nothing here panics, and anything malformed is refused with a reason.

use crate::core::{is_js_whitespace, join_words, utf16_len};
use crate::types::{AiResourceType, ResourceCommandTier};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fmt;

/// The program every cloud command starts with.
pub const CLOUD_PROGRAM: &str = "cloud";

/// A cloud the catalog knows, spelled as `CloudProvider` spells it (`aws`, `azure`, `gcp`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CloudProvider {
    Aws,
    Azure,
    Gcp,
}

impl CloudProvider {
    /// Every cloud, in Node's order (`ALL_CLOUD_CATALOG_PROVIDERS`).
    pub const ALL: [CloudProvider; 3] =
        [CloudProvider::Aws, CloudProvider::Azure, CloudProvider::Gcp];

    /// `aws`, `azure`, `gcp`.
    pub const fn key(self) -> &'static str {
        match self {
            CloudProvider::Aws => "aws",
            CloudProvider::Azure => "azure",
            CloudProvider::Gcp => "gcp",
        }
    }

    /// The cloud's name (`CLOUD_CATALOG_PROVIDER_NAMES`).
    pub const fn name(self) -> &'static str {
        match self {
            CloudProvider::Aws => "AWS",
            CloudProvider::Azure => "Azure",
            CloudProvider::Gcp => "Google Cloud",
        }
    }

    /// What the cloud calls the id a command takes (`CLOUD_RESOURCE_ID_NAMES`).
    pub const fn resource_id_name(self) -> &'static str {
        match self {
            CloudProvider::Aws => "ARN",
            CloudProvider::Azure => "Azure resource ID",
            CloudProvider::Gcp => "Google Cloud full resource name",
        }
    }

    /// The cloud a resource type's agent acts in, or `None` for any other type
    /// (`getCloudCatalogProvider`).
    pub const fn of(resource_type: AiResourceType) -> Option<CloudProvider> {
        match resource_type {
            AiResourceType::AwsAccount => Some(CloudProvider::Aws),
            AiResourceType::AzureSubscription => Some(CloudProvider::Azure),
            AiResourceType::GoogleCloudProject => Some(CloudProvider::Gcp),
            _ => None,
        }
    }
}

// ---- Kinds of resource ----------------------------------------------------------------------

/// A kind of resource the catalog's operations know, read from the id itself
/// (`CloudResourceKindSpec`). Reads take any resource of the cloud; a change takes only the kinds
/// its operation lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloudResourceKindSpec {
    pub provider: CloudProvider,
    /// Lowercase words joined by dashes: `ecs-service`, `virtual-machine`.
    pub kind: &'static str,
    /// How sentences name it: `ECS service`.
    pub display_name: &'static str,
}

/// "an ECS service", "a container group" (`withCloudArticle`): `an` before a vowel, or an
/// initialism read with one (RDS, SQS).
pub fn with_cloud_article(name: &str) -> String {
    let initialism = ["RDS", "SQS"].iter().any(|initialism| {
        name.strip_prefix(initialism).is_some_and(|rest| {
            !rest
                .chars()
                .next()
                .is_some_and(|next| next.is_ascii_alphanumeric() || next == '_')
        })
    });
    let vowel = name.starts_with(|c: char| "AEIOUaeiou".contains(c));
    format!("{} {name}", if initialism || vowel { "an" } else { "a" })
}

/// The kind `kind` of `provider`, if the catalog knows it (`getCloudResourceKind`).
pub fn get_cloud_resource_kind(
    provider: CloudProvider,
    kind: Option<&str>,
) -> Option<&'static CloudResourceKindSpec> {
    let kind = kind.filter(|kind| !kind.is_empty())?;
    CLOUD_RESOURCE_KINDS
        .iter()
        .find(|spec| spec.provider == provider && spec.kind == kind)
}

// ---- Resource ids ---------------------------------------------------------------------------

/// One resource id, read (`ParsedCloudResource`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCloudResource {
    pub provider: CloudProvider,
    /// The id in its canonical form (what the command carries).
    pub id: String,
    /// The account the id names: the AWS account id, the Azure subscription id (lowercase) or
    /// the Google Cloud project (an id or a number). Empty for an AWS id without one.
    pub account_id: String,
    /// The AWS Region, the Google Cloud zone's region or location.
    pub region: Option<String>,
    /// The Google Cloud zone of a zonal resource.
    pub zone: Option<String>,
    /// A kind the catalog knows, or `None` (fine for reads).
    pub kind: Option<&'static str>,
    /// The parts the agent addresses the resource by: cluster and service, instanceId, name,
    /// functionName and alias, queueName, resourceGroup, server, location, ...
    pub parts: BTreeMap<&'static str, String>,
}

impl ParsedCloudResource {
    /// One of its parts, or "" when it has none of that name.
    pub fn part(&self, key: &str) -> &str {
        self.parts.get(key).map_or("", String::as_str)
    }
}

/// The longest id the catalog reads (an ARN is at most 2048 characters).
pub const CLOUD_MAX_RESOURCE_ID_LENGTH: usize = 1600;

/// The longest word quoted back in a refusal.
const MAX_QUOTED_WORD_LENGTH: usize = 64;

/// One character as `JSON.stringify` writes it inside a string.
fn push_json_char(out: &mut String, character: char) {
    match character {
        '"' => out.push_str("\\\""),
        '\\' => out.push_str("\\\\"),
        '\u{8}' => out.push_str("\\b"),
        '\u{c}' => out.push_str("\\f"),
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        '\t' => out.push_str("\\t"),
        c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
        c => out.push(c),
    }
}

/// A string as `JSON.stringify` writes it.
pub(crate) fn json_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for character in text.chars() {
        push_json_char(&mut out, character);
    }
    out.push('"');
    out
}

/// A word as a refusal quotes it: JSON-escaped, and cut when it is long (`quoteCloudWord`). The
/// cut is at 64 UTF-16 code units, as JavaScript's `slice` makes it: one that falls inside a
/// character keeps its first half, which JSON writes as an escape.
pub fn quote_cloud_word(word: &str) -> String {
    let long = utf16_len(word) > MAX_QUOTED_WORD_LENGTH;
    let mut out = String::with_capacity(word.len().min(256) + 5);
    out.push('"');
    let mut used = 0usize;
    for character in word.chars() {
        let width = character.len_utf16();
        if long && used + width > MAX_QUOTED_WORD_LENGTH {
            if used < MAX_QUOTED_WORD_LENGTH {
                let mut units = [0u16; 2];
                if let Some(high) = character.encode_utf16(&mut units).first() {
                    out.push_str(&format!("\\u{high:04x}"));
                }
            }
            break;
        }
        used += width;
        push_json_char(&mut out, character);
    }
    if long {
        out.push_str("...");
    }
    out.push('"');
    out
}

/// Whether `text` is `least` to `most` characters long, each of them `allowed`.
fn made_of(text: &str, least: usize, most: usize, allowed: impl Fn(char) -> bool) -> bool {
    let mut count = 0usize;
    for character in text.chars() {
        if !allowed(character) {
            return false;
        }
        count += 1;
        if count > most {
            return false;
        }
    }
    count >= least
}

fn is_lower_hex(c: char) -> bool {
    c.is_ascii_digit() || ('a'..='f').contains(&c)
}

fn is_any_hex(c: char) -> bool {
    c.is_ascii_hexdigit()
}

fn is_lower_alnum(c: char) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit()
}

/// A UUID: hex groups of 8-4-4-4-12, each character `hex`.
fn is_uuid_of(text: &str, hex: fn(char) -> bool) -> bool {
    let groups: Vec<&str> = text.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8usize, 4, 4, 4, 12])
            .all(|(group, length)| made_of(group, length, length, hex))
}

/// `[first][middle]{..}[last]` names: the first character `first`, the last `last` (when there
/// are two or more), the rest `middle`, `least` to `most` characters in all.
fn is_bounded_name(
    text: &str,
    least: usize,
    most: usize,
    first: fn(char) -> bool,
    middle: fn(char) -> bool,
    last: fn(char) -> bool,
) -> bool {
    let characters: Vec<char> = text.chars().collect();
    let count = characters.len();
    if count < least || count > most {
        return false;
    }
    characters.iter().enumerate().all(|(index, character)| {
        if index == 0 {
            first(*character)
        } else if index + 1 == count {
            last(*character)
        } else {
            middle(*character)
        }
    })
}

// AWS_PARTITION_REGEX: /^aws(?:-cn|-us-gov|-iso|-iso-b)?$/
fn is_aws_partition(text: &str) -> bool {
    matches!(
        text,
        "aws" | "aws-cn" | "aws-us-gov" | "aws-iso" | "aws-iso-b"
    )
}

// AWS_SERVICE_REGEX: /^[a-z0-9][a-z0-9-]{0,62}$/
fn is_aws_service(text: &str) -> bool {
    is_bounded_name(
        text,
        1,
        63,
        is_lower_alnum,
        |c| is_lower_alnum(c) || c == '-',
        |c| is_lower_alnum(c) || c == '-',
    )
}

// AWS_REGION_REGEX: /^[a-z]{2}(?:-gov|-iso|-isob)?-[a-z]{2,12}-[0-9]{1,2}$/
fn is_aws_region(text: &str) -> bool {
    let parts: Vec<&str> = text.split('-').collect();
    let read = |area: &str, direction: &str, number: &str| {
        made_of(area, 2, 2, |c| c.is_ascii_lowercase())
            && made_of(direction, 2, 12, |c| c.is_ascii_lowercase())
            && made_of(number, 1, 2, |c| c.is_ascii_digit())
    };
    match parts.as_slice() {
        [area, direction, number] => read(area, direction, number),
        [area, special, direction, number] => {
            matches!(*special, "gov" | "iso" | "isob") && read(area, direction, number)
        }
        _ => false,
    }
}

fn is_digits(text: &str, least: usize, most: usize) -> bool {
    made_of(text, least, most, |c| c.is_ascii_digit())
}

// AWS_RESOURCE_PART_REGEX: /^[A-Za-z0-9_.:/@+=,$#-]{1,1500}$/
fn is_aws_resource_part(text: &str) -> bool {
    made_of(text, 1, 1500, |c| {
        c.is_ascii_alphanumeric() || "_.:/@+=,$#-".contains(c)
    })
}

// AWS_ECS_NAME_REGEX: /^[A-Za-z0-9_-]{1,255}$/
fn is_aws_ecs_name(text: &str) -> bool {
    made_of(text, 1, 255, |c| {
        c.is_ascii_alphanumeric() || c == '_' || c == '-'
    })
}

// AWS_EC2_INSTANCE_REGEX: /^i-(?:[0-9a-f]{8}|[0-9a-f]{17})$/
fn is_aws_ec2_instance(text: &str) -> bool {
    text.strip_prefix("i-")
        .is_some_and(|hex| made_of(hex, 8, 8, is_lower_hex) || made_of(hex, 17, 17, is_lower_hex))
}

// AWS_RDS_NAME_REGEX: /^[A-Za-z][A-Za-z0-9-]{0,62}$/
fn is_aws_rds_name(text: &str) -> bool {
    is_bounded_name(
        text,
        1,
        63,
        |c| c.is_ascii_alphabetic(),
        |c| c.is_ascii_alphanumeric() || c == '-',
        |c| c.is_ascii_alphanumeric() || c == '-',
    )
}

// AWS_ASG_NAME_REGEX: /^[A-Za-z0-9._@+=,-]{1,255}$/
fn is_aws_asg_name(text: &str) -> bool {
    made_of(text, 1, 255, |c| {
        c.is_ascii_alphanumeric() || "._@+=,-".contains(c)
    })
}

// AWS_LAMBDA_NAME_REGEX: /^[A-Za-z0-9_-]{1,64}$/
fn is_aws_lambda_name(text: &str) -> bool {
    made_of(text, 1, 64, |c| {
        c.is_ascii_alphanumeric() || c == '_' || c == '-'
    })
}

// AWS_LAMBDA_QUALIFIER_REGEX: /^(?:\$LATEST|[A-Za-z0-9_-]{1,128})$/
fn is_aws_lambda_qualifier(text: &str) -> bool {
    text == "$LATEST"
        || made_of(text, 1, 128, |c| {
            c.is_ascii_alphanumeric() || c == '_' || c == '-'
        })
}

// AWS_SQS_NAME_REGEX: /^[A-Za-z0-9_-]{1,80}(?:\.fifo)?$/
fn is_aws_sqs_name(text: &str) -> bool {
    let name = |text: &str| {
        made_of(text, 1, 80, |c| {
            c.is_ascii_alphanumeric() || c == '_' || c == '-'
        })
    };
    name(text) || text.strip_suffix(".fifo").is_some_and(name)
}

// AWS_ELB_NAME_REGEX: /^[A-Za-z0-9-]{1,32}$/
fn is_aws_elb_name(text: &str) -> bool {
    made_of(text, 1, 32, |c| c.is_ascii_alphanumeric() || c == '-')
}

// AWS_APP_RUNNER_NAME_REGEX: /^[A-Za-z0-9][A-Za-z0-9_-]{3,39}$/
fn is_aws_app_runner_name(text: &str) -> bool {
    is_bounded_name(
        text,
        4,
        40,
        |c| c.is_ascii_alphanumeric(),
        |c| c.is_ascii_alphanumeric() || c == '_' || c == '-',
        |c| c.is_ascii_alphanumeric() || c == '_' || c == '-',
    )
}

// AWS_BEANSTALK_APPLICATION_REGEX: /^[A-Za-z0-9._-]{1,100}$/
fn is_aws_beanstalk_application(text: &str) -> bool {
    made_of(text, 1, 100, |c| {
        c.is_ascii_alphanumeric() || "._-".contains(c)
    })
}

// AWS_BEANSTALK_ENVIRONMENT_REGEX: /^[A-Za-z0-9][A-Za-z0-9-]{2,38}[A-Za-z0-9]$/
fn is_aws_beanstalk_environment(text: &str) -> bool {
    is_bounded_name(
        text,
        4,
        40,
        |c| c.is_ascii_alphanumeric(),
        |c| c.is_ascii_alphanumeric() || c == '-',
        |c| c.is_ascii_alphanumeric(),
    )
}

/// `arn:partition:service:region:account:resource`, with the kinds the catalog's changes take
/// read out of the resource part (`parseAwsArn`).
fn parse_aws_arn(id: &str) -> Result<ParsedCloudResource, String> {
    let not_arn = || {
        format!(
            "an AWS resource is named by its ARN, such as arn:aws:ecs:us-east-1:123456789012:service/prod/web (got {})",
            quote_cloud_word(id)
        )
    };
    if !id.starts_with("arn:") {
        return Err(not_arn());
    }
    // The first five fields end at a colon; the resource part may hold more.
    let mut fields: Vec<&str> = Vec::with_capacity(5);
    let mut rest = id;
    for _ in 0..5 {
        let Some((field, after)) = rest.split_once(':') else {
            return Err(not_arn());
        };
        fields.push(field);
        rest = after;
    }
    let field = |index: usize| fields.get(index).copied().unwrap_or_default();
    let (partition, service, region, account) = (field(1), field(2), field(3), field(4));
    let resource_part = rest;
    if !is_aws_partition(partition)
        || !is_aws_service(service)
        || (!region.is_empty() && !is_aws_region(region))
        || (!account.is_empty() && !is_digits(account, 12, 12))
        || !is_aws_resource_part(resource_part)
    {
        return Err(not_arn());
    }
    let mut resource = ParsedCloudResource {
        provider: CloudProvider::Aws,
        id: id.to_string(),
        account_id: account.to_string(),
        region: (!region.is_empty()).then(|| region.to_string()),
        zone: None,
        kind: None,
        parts: BTreeMap::from([
            ("service", service.to_string()),
            ("partition", partition.to_string()),
        ]),
    };
    let slash: Vec<&str> = resource_part.split('/').collect();
    let colon: Vec<&str> = resource_part.split(':').collect();
    let slash_at = |index: usize| slash.get(index).copied().unwrap_or_default();
    let colon_at = |index: usize| colon.get(index).copied().unwrap_or_default();
    let set = |resource: &mut ParsedCloudResource, key: &'static str, value: &str| {
        resource.parts.insert(key, value.to_string());
    };
    match service {
        "ecs"
            if slash.len() == 3
                && slash_at(0) == "service"
                && is_aws_ecs_name(slash_at(1))
                && is_aws_ecs_name(slash_at(2)) =>
        {
            resource.kind = Some("ecs-service");
            set(&mut resource, "cluster", slash_at(1));
            set(&mut resource, "name", slash_at(2));
        }
        "ec2"
            if slash.len() == 2
                && slash_at(0) == "instance"
                && is_aws_ec2_instance(slash_at(1)) =>
        {
            resource.kind = Some("ec2-instance");
            set(&mut resource, "instanceId", slash_at(1));
        }
        "rds"
            if colon.len() == 2
                && (colon_at(0) == "db" || colon_at(0) == "cluster")
                && is_aws_rds_name(colon_at(1)) =>
        {
            resource.kind = Some(if colon_at(0) == "db" {
                "rds-instance"
            } else {
                "rds-cluster"
            });
            set(&mut resource, "name", colon_at(1));
        }
        "autoscaling"
            if colon.len() == 3
                && colon_at(0) == "autoScalingGroup"
                && is_uuid_of(colon_at(1), is_lower_hex)
                && colon_at(2)
                    .strip_prefix("autoScalingGroupName/")
                    .is_some_and(is_aws_asg_name) =>
        {
            resource.kind = Some("autoscaling-group");
            let group = colon_at(2).strip_prefix("autoScalingGroupName/");
            set(&mut resource, "name", group.unwrap_or_default());
        }
        "lambda"
            if colon_at(0) == "function"
                && (colon.len() == 2 || colon.len() == 3)
                && is_aws_lambda_name(colon_at(1)) =>
        {
            set(&mut resource, "functionName", colon_at(1));
            if colon.len() == 2 {
                resource.kind = Some("lambda-function");
            } else {
                let qualifier = colon_at(2);
                if !is_aws_lambda_qualifier(qualifier) {
                    return Err(not_arn());
                }
                // A version (digits or $LATEST) is not an alias: it never moves.
                if qualifier != "$LATEST" && !is_digits(qualifier, 1, usize::MAX) {
                    resource.kind = Some("lambda-alias");
                    set(&mut resource, "alias", qualifier);
                }
            }
        }
        "sqs" if colon.len() == 1 && is_aws_sqs_name(resource_part) => {
            resource.kind = Some("sqs-queue");
            set(&mut resource, "queueName", resource_part);
        }
        "elasticloadbalancing" => {
            let is_id = |text: &str| made_of(text, 16, 16, is_lower_hex);
            if slash.len() == 3
                && slash_at(0) == "targetgroup"
                && is_aws_elb_name(slash_at(1))
                && is_id(slash_at(2))
            {
                resource.kind = Some("elb-target-group");
                set(&mut resource, "name", slash_at(1));
            } else if slash.len() == 4
                && slash_at(0) == "loadbalancer"
                && (slash_at(1) == "app" || slash_at(1) == "net")
                && is_aws_elb_name(slash_at(2))
                && is_id(slash_at(3))
            {
                resource.kind = Some("elb-load-balancer");
                set(&mut resource, "name", slash_at(2));
            }
        }
        "apprunner"
            if slash.len() == 3
                && slash_at(0) == "service"
                && is_aws_app_runner_name(slash_at(1))
                && made_of(slash_at(2), 32, 32, is_lower_hex) =>
        {
            resource.kind = Some("apprunner-service");
            set(&mut resource, "name", slash_at(1));
            set(&mut resource, "serviceId", slash_at(2));
        }
        "elasticbeanstalk"
            if slash.len() == 3
                && slash_at(0) == "environment"
                && is_aws_beanstalk_application(slash_at(1))
                && is_aws_beanstalk_environment(slash_at(2)) =>
        {
            resource.kind = Some("beanstalk-environment");
            set(&mut resource, "application", slash_at(1));
            set(&mut resource, "name", slash_at(2));
        }
        _ => {}
    }
    Ok(resource)
}

/// The Azure kinds, by provider namespace and type path (compared lowercased).
const AZURE_KINDS_BY_TYPE: &[(&str, &str)] = &[
    ("microsoft.web/sites", "app-service"),
    ("microsoft.web/serverfarms", "app-service-plan"),
    ("microsoft.app/containerapps", "container-app"),
    (
        "microsoft.containerinstance/containergroups",
        "container-group",
    ),
    ("microsoft.compute/virtualmachines", "virtual-machine"),
    ("microsoft.compute/virtualmachinescalesets", "vm-scale-set"),
    (
        "microsoft.dbforpostgresql/flexibleservers",
        "postgresql-flexible-server",
    ),
    (
        "microsoft.dbformysql/flexibleservers",
        "mysql-flexible-server",
    ),
    ("microsoft.sql/servers/failovergroups", "sql-failover-group"),
];

// AZURE_TYPE_REGEX: /^[A-Za-z][A-Za-z0-9]{0,63}$/
fn is_azure_type(text: &str) -> bool {
    is_bounded_name(
        text,
        1,
        64,
        |c| c.is_ascii_alphabetic(),
        |c| c.is_ascii_alphanumeric(),
        |c| c.is_ascii_alphanumeric(),
    )
}

// AZURE_NAMESPACE_REGEX: /^[A-Za-z][A-Za-z0-9]{0,63}(?:\.[A-Za-z][A-Za-z0-9]{0,63}){1,3}$/
fn is_azure_namespace(text: &str) -> bool {
    let parts: Vec<&str> = text.split('.').collect();
    (2..=4).contains(&parts.len()) && parts.iter().all(|part| is_azure_type(part))
}

// AZURE_NAME_REGEX and AZURE_RESOURCE_GROUP_REGEX: /^[A-Za-z0-9._()-]{1,N}$/
fn is_azure_name(text: &str, most: usize) -> bool {
    made_of(text, 1, most, |c| {
        c.is_ascii_alphanumeric() || "._()-".contains(c)
    })
}

/// `/subscriptions/<id>/resourceGroups/<group>/providers/<Namespace>/<type>/<name>
/// [/<type>/<name>]...`, compared case-insensitively as Azure does (`parseAzureResourceId`).
fn parse_azure_resource_id(id: &str) -> Result<ParsedCloudResource, String> {
    let not_id = || {
        format!(
            "an Azure resource is named by its resource ID, such as /subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/prod/providers/Microsoft.Web/sites/web (got {})",
            quote_cloud_word(id)
        )
    };
    let segments: Vec<&str> = id.split('/').collect();
    let at = |index: usize| segments.get(index).copied().unwrap_or_default();
    // "", subscriptions, id, resourceGroups, group, providers, namespace, then type/name pairs.
    if segments.len() < 9
        || segments.len() > 13
        || segments.len().is_multiple_of(2)
        || !at(0).is_empty()
        || at(1).to_lowercase() != "subscriptions"
        || !is_uuid_of(at(2), is_any_hex)
        || at(3).to_lowercase() != "resourcegroups"
        || !is_azure_name(at(4), 90)
        || at(4).ends_with('.')
        || at(5).to_lowercase() != "providers"
        || !is_azure_namespace(at(6))
    {
        return Err(not_id());
    }
    let mut types: Vec<&str> = Vec::new();
    let mut names: Vec<&str> = Vec::new();
    let mut index = 7;
    while index < segments.len() {
        let (kind, name) = (at(index), at(index + 1));
        if !is_azure_type(kind) || !is_azure_name(name, 260) {
            return Err(not_id());
        }
        types.push(kind);
        names.push(name);
        index += 2;
    }
    let mut type_path = vec![at(6)];
    type_path.extend(types.iter().copied());
    let type_path = type_path.join("/").to_lowercase();
    let kind = AZURE_KINDS_BY_TYPE
        .iter()
        .find(|(path, _)| *path == type_path)
        .map(|(_, kind)| *kind);
    let mut parts = BTreeMap::from([
        ("resourceGroup", at(4).to_string()),
        ("namespace", at(6).to_string()),
        (
            "name",
            names.last().copied().unwrap_or_default().to_string(),
        ),
    ]);
    if kind == Some("sql-failover-group") {
        parts.insert(
            "server",
            names.first().copied().unwrap_or_default().to_string(),
        );
    }
    Ok(ParsedCloudResource {
        provider: CloudProvider::Azure,
        id: id.to_string(),
        account_id: at(2).to_lowercase(),
        region: None,
        zone: None,
        kind,
        parts,
    })
}

// GCP_PROJECT_REGEX: /^(?:[a-z][a-z0-9-]{4,28}[a-z0-9]|[0-9]{1,20})$/
fn is_gcp_project(text: &str) -> bool {
    is_bounded_name(
        text,
        6,
        30,
        |c| c.is_ascii_lowercase(),
        |c| is_lower_alnum(c) || c == '-',
        is_lower_alnum,
    ) || is_digits(text, 1, 20)
}

// GCP_SERVICE_HOST_REGEX: /^[a-z][a-z0-9-]{0,62}\.googleapis\.com$/
fn is_gcp_service_host(text: &str) -> bool {
    text.strip_suffix(".googleapis.com").is_some_and(|name| {
        is_bounded_name(
            name,
            1,
            63,
            |c| c.is_ascii_lowercase(),
            |c| is_lower_alnum(c) || c == '-',
            |c| is_lower_alnum(c) || c == '-',
        )
    })
}

// GCP_PATH_SEGMENT_REGEX: /^[A-Za-z0-9._~@-]{1,255}$/
fn is_gcp_path_segment(text: &str) -> bool {
    made_of(text, 1, 255, |c| {
        c.is_ascii_alphanumeric() || "._~@-".contains(c)
    })
}

/// `[a-z]+[0-9]{1,2}`: letters, then one or two digits.
fn is_letters_then_digits(text: &str) -> bool {
    let digits = text.chars().rev().take_while(char::is_ascii_digit).count();
    let letters = text
        .get(..text.len().saturating_sub(digits))
        .unwrap_or_default();
    (1..=2).contains(&digits)
        && !letters.is_empty()
        && letters.chars().all(|c| c.is_ascii_lowercase())
}

// GCP_REGION_REGEX: /^[a-z]+-[a-z]+[0-9]{1,2}$/
fn is_gcp_region(text: &str) -> bool {
    match text.split('-').collect::<Vec<_>>().as_slice() {
        [area, name] => {
            !area.is_empty()
                && area.chars().all(|c| c.is_ascii_lowercase())
                && is_letters_then_digits(name)
        }
        _ => false,
    }
}

// GCP_ZONE_REGEX: /^[a-z]+-[a-z]+[0-9]{1,2}-[a-z]$/
fn is_gcp_zone(text: &str) -> bool {
    match text.rsplit_once('-') {
        Some((region, letter)) => {
            is_gcp_region(region) && made_of(letter, 1, 1, |c| c.is_ascii_lowercase())
        }
        None => false,
    }
}

/// `^[a-z](?:[-a-z0-9]{0,N}[a-z0-9])?$`, `most` characters at most.
fn is_gcp_dns_name(text: &str, most: usize) -> bool {
    is_bounded_name(
        text,
        1,
        most,
        |c| c.is_ascii_lowercase(),
        |c| is_lower_alnum(c) || c == '-',
        is_lower_alnum,
    )
}

// GCP_SQL_NAME_REGEX: /^[a-z][a-z0-9-]{0,97}$/
fn is_gcp_sql_name(text: &str) -> bool {
    is_bounded_name(
        text,
        1,
        98,
        |c| c.is_ascii_lowercase(),
        |c| is_lower_alnum(c) || c == '-',
        |c| is_lower_alnum(c) || c == '-',
    )
}

// GCP_APP_ENGINE_SERVICE_REGEX: /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/
fn is_gcp_app_engine_service(text: &str) -> bool {
    is_bounded_name(
        text,
        1,
        63,
        is_lower_alnum,
        |c| is_lower_alnum(c) || c == '-',
        is_lower_alnum,
    )
}

/// The API App Engine's apps are named under: `/apps/<the app's project>/...`.
const GCP_APP_ENGINE_HOST: &str = "appengine.googleapis.com";

/// `//<service>.googleapis.com/projects/<project>/...`, the form Cloud Asset Inventory names
/// resources by. Cloud SQL is named by cloudsql (sqladmin is read as the same). App Engine names
/// an app by its project under apps instead (`parseGcpResourceName`).
fn parse_gcp_resource_name(id: &str) -> Result<ParsedCloudResource, String> {
    let not_name = || {
        format!(
            "a Google Cloud resource is named by its full resource name, such as //run.googleapis.com/projects/my-project/locations/us-central1/services/web (got {})",
            quote_cloud_word(id)
        )
    };
    let Some(path) = id.strip_prefix("//") else {
        return Err(not_name());
    };
    let segments: Vec<&str> = path.split('/').collect();
    let at = |index: usize| segments.get(index).copied().unwrap_or_default();
    let host = at(0);
    let scope = if host == GCP_APP_ENGINE_HOST && at(1) == "apps" {
        "apps"
    } else {
        "projects"
    };
    if !is_gcp_service_host(host)
        || segments.len() < 3
        || segments.len() > 12
        || at(1) != scope
        || !is_gcp_project(at(2))
    {
        return Err(not_name());
    }
    if segments
        .iter()
        .skip(1)
        .any(|segment| !is_gcp_path_segment(segment))
    {
        return Err(not_name());
    }
    let service = if host == "sqladmin.googleapis.com" {
        "cloudsql.googleapis.com"
    } else {
        host
    };
    let mut canonical = vec![service];
    canonical.extend(segments.iter().skip(1).copied());
    let rest: Vec<&str> = segments.iter().skip(3).copied().collect();
    let rest_at = |index: usize| rest.get(index).copied().unwrap_or_default();
    let mut resource = ParsedCloudResource {
        provider: CloudProvider::Gcp,
        id: format!("//{}", canonical.join("/")),
        account_id: at(2).to_string(),
        region: None,
        zone: None,
        kind: None,
        parts: BTreeMap::from([
            ("project", at(2).to_string()),
            ("service", service.to_string()),
        ]),
    };
    if service == "compute.googleapis.com" && rest.len() == 4 {
        let (place, place_name, collection, name) =
            (rest_at(0), rest_at(1), rest_at(2), rest_at(3));
        if place == "zones"
            && is_gcp_zone(place_name)
            && is_gcp_dns_name(name, 63)
            && (collection == "instances" || collection == "instanceGroupManagers")
        {
            resource.kind = Some(if collection == "instances" {
                "compute-instance"
            } else {
                "managed-instance-group"
            });
            resource.zone = Some(place_name.to_string());
            resource.region = Some(
                place_name
                    .rsplit_once('-')
                    .map_or(place_name, |(region, _)| region)
                    .to_string(),
            );
            resource.parts.insert("zone", place_name.to_string());
            resource.parts.insert("name", name.to_string());
        } else if place == "regions"
            && is_gcp_region(place_name)
            && collection == "instanceGroupManagers"
            && is_gcp_dns_name(name, 63)
        {
            resource.kind = Some("managed-instance-group");
            resource.region = Some(place_name.to_string());
            resource.parts.insert("region", place_name.to_string());
            resource.parts.insert("name", name.to_string());
        }
    } else if service == "run.googleapis.com"
        && rest.len() == 4
        && rest_at(0) == "locations"
        && is_gcp_region(rest_at(1))
        && rest_at(2) == "services"
        && is_gcp_dns_name(rest_at(3), 49)
    {
        resource.kind = Some("cloud-run-service");
        resource.region = Some(rest_at(1).to_string());
        resource.parts.insert("location", rest_at(1).to_string());
        resource.parts.insert("name", rest_at(3).to_string());
    } else if service == "cloudsql.googleapis.com"
        && rest.len() == 2
        && rest_at(0) == "instances"
        && is_gcp_sql_name(rest_at(1))
    {
        resource.kind = Some("cloud-sql-instance");
        resource.parts.insert("name", rest_at(1).to_string());
    } else if scope == "apps"
        && rest.len() == 2
        && rest_at(0) == "services"
        && is_gcp_app_engine_service(rest_at(1))
    {
        // A service, whichever of its versions serve it.
        resource.kind = Some("app-engine-service");
        resource.parts.insert("name", rest_at(1).to_string());
    }
    Ok(resource)
}

/// Read one resource id of this cloud, or say why it is not one (`parseCloudResourceId`).
pub fn parse_cloud_resource_id(
    provider: CloudProvider,
    value: &str,
) -> Result<ParsedCloudResource, String> {
    if value.is_empty() {
        return Err(format!(
            "name the resource by its {}",
            provider.resource_id_name()
        ));
    }
    let length = utf16_len(value);
    if length > CLOUD_MAX_RESOURCE_ID_LENGTH {
        return Err(format!(
            "the {} is {length} characters long; the most cloud reads is {CLOUD_MAX_RESOURCE_ID_LENGTH}",
            provider.resource_id_name()
        ));
    }
    match provider {
        CloudProvider::Aws => parse_aws_arn(value),
        CloudProvider::Azure => parse_azure_resource_id(value),
        CloudProvider::Gcp => parse_gcp_resource_name(value),
    }
}

/// The target a change names, as write-scope globs and protected targets see it: the id itself,
/// lowercased for Azure, whose ids are case-insensitive (`getCloudWriteTarget`).
pub fn get_cloud_write_target(resource: &ParsedCloudResource) -> String {
    if resource.provider == CloudProvider::Azure {
        resource.id.to_lowercase()
    } else {
        resource.id.clone()
    }
}

/// Whether two ids name the same resource the way each cloud compares them: Azure ids
/// case-insensitively, the others exactly (`isSameCloudResourceId`).
pub fn is_same_cloud_resource_id(provider: CloudProvider, left: &str, right: &str) -> bool {
    if provider == CloudProvider::Azure {
        left.to_lowercase() == right.to_lowercase()
    } else {
        left == right
    }
}

// ---- Parameters -----------------------------------------------------------------------------

/// How a flag's value is read (`CloudParamKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudParamKind {
    /// A whole number within `[minimum, maximum]`, written without leading zeros.
    Integer,
    /// A version or revision to move to: `[A-Za-z0-9._:$-]`, not starting with "-".
    Version,
    /// An App Service deployment slot's name.
    SlotName,
    /// A concurrency limit: a whole number, or "none" for no explicit limit.
    Limit,
    /// Words to search log lines for: letters, digits, spaces and `. _ : / @ = , + # ( ) -`.
    SearchText,
}

/// One flag of an operation (`CloudParamSpec`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloudParamSpec {
    /// The flag's name without dashes.
    pub name: &'static str,
    pub kind: CloudParamKind,
    /// How the guide writes the value ("N", "VERSION", "TEXT").
    pub value_label: &'static str,
    pub description: &'static str,
    /// Integer and Limit only.
    pub minimum: Option<u32>,
    pub maximum: Option<u32>,
    /// What the runner uses when the flag is not given (Integer only).
    pub default_value: Option<u32>,
    /// Must be given (for the kinds it applies to).
    pub required: bool,
    /// The kinds it applies to; `None` means every kind the operation supports.
    pub kinds: Option<&'static [&'static str]>,
}

pub const CLOUD_MAX_COUNT: u32 = 1000;
pub const CLOUD_MAX_LIMIT_VALUE: u32 = 10000;
pub const CLOUD_MAX_EVENT_HOURS: u32 = 72;
pub const CLOUD_DEFAULT_EVENT_HOURS: u32 = 6;
pub const CLOUD_MAX_LOG_MINUTES: u32 = 1440;
pub const CLOUD_DEFAULT_LOG_MINUTES: u32 = 60;
pub const CLOUD_MAX_ROW_LIMIT: u32 = 200;
pub const CLOUD_DEFAULT_ROW_LIMIT: u32 = 50;
pub const CLOUD_MAX_SEARCH_TEXT_LENGTH: usize = 128;
pub const CLOUD_MAX_VERSION_LENGTH: usize = 255;

// ---- Operations -----------------------------------------------------------------------------

/// How one operation applies to one kind of resource: its tier, whether a person must always
/// approve it, the ONE API call that makes it and the permissions the agent's role needs for it
/// (`CloudOperationKindSpec`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloudOperationKindSpec {
    pub provider: CloudProvider,
    /// A kind of [`CLOUD_RESOURCE_KINDS`], or `*`: any resource of the cloud (reads).
    pub kind: &'static str,
    pub tier: ResourceCommandTier,
    pub requires_human: bool,
    /// The call, as the plan names it: "ecs:UpdateService with forceNewDeployment".
    pub api_call: &'static str,
    /// AWS IAM actions, Azure RBAC actions or Google Cloud IAM permissions.
    pub permissions: &'static [&'static str],
}

/// Where an operation runs (`CloudOperationRunsOn`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudOperationRunsOn {
    Server,
    Agent,
}

/// How a change is undone: the operation that puts the resource back, and the flag that takes
/// the value the change replaced (`CloudUndoSpec`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloudUndoSpec {
    pub operation: &'static str,
    /// The flag the replaced value goes in, e.g. "count"; `None`: the inverse takes none.
    pub value_flag: Option<&'static str>,
    /// The key of the reported replaced value it reads.
    pub value_key: Option<&'static str>,
    /// Flags of the change carried over as they are (the slot of a swap).
    pub keep_flags: &'static [&'static str],
}

/// One operation of the catalog (`CloudOperationSpec`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloudOperationSpec {
    /// Canonical name: lowercase words joined by dashes.
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub runs_on: CloudOperationRunsOn,
    /// One line: what it shows or does (for the guides and the policy's reason).
    pub summary: &'static str,
    /// Whether it names a resource (every operation but whoami).
    pub takes_resource: bool,
    pub kinds: &'static [CloudOperationKindSpec],
    /// The flags it takes, in canonical order.
    pub flags: &'static [CloudParamSpec],
    /// How the change is undone; `None` for reads and for changes with nothing to undo.
    pub undo: Option<CloudUndoSpec>,
    /// For a change with nothing to undo: why, in a few words.
    pub undo_note: &'static str,
}

const READ: ResourceCommandTier = ResourceCommandTier::Read;
const SAFE: ResourceCommandTier = ResourceCommandTier::SafeWrite;
const RISKY: ResourceCommandTier = ResourceCommandTier::RiskyWrite;

/// The canonical operation names, in catalog order (`CLOUD_OPERATION_NAMES`).
pub fn cloud_operation_names() -> Vec<&'static str> {
    CLOUD_OPERATIONS
        .iter()
        .map(|operation| operation.name)
        .collect()
}

/// The changes (every operation the agent runs but whoami), in catalog order
/// (`CLOUD_CHANGE_OPERATION_NAMES`).
pub fn cloud_change_operation_names() -> Vec<&'static str> {
    CLOUD_OPERATIONS
        .iter()
        .filter(|operation| is_cloud_change_operation(operation))
        .map(|operation| operation.name)
        .collect()
}

/// The word that makes a command a DRY RUN of one change: `cloud dry-run <change> RESOURCE
/// [--flag value]`, the change written exactly as it would run (`CLOUD_DRY_RUN_OPERATION_NAME`).
pub const CLOUD_DRY_RUN_OPERATION_NAME: &str = "dry-run";

/// A dry run of one change (`CLOUD_DRY_RUN_OPERATION`). The Cloud AI agent checks the change the
/// way it would before making it, reads the value it would replace, and stops before the ONE
/// call that makes it. It is a Read, so an investigation may run it. It is no operation of its
/// own on any kind of resource, so it is not in [`CLOUD_OPERATIONS`].
pub static CLOUD_DRY_RUN_OPERATION: CloudOperationSpec = CloudOperationSpec {
    name: CLOUD_DRY_RUN_OPERATION_NAME,
    aliases: &[],
    runs_on: CloudOperationRunsOn::Agent,
    summary: "checks one change the way the agent would make it and reads the value it would replace, without making it",
    takes_resource: true,
    kinds: &[],
    flags: &[],
    undo: None,
    undo_note: "a dry run changes nothing",
};

/// Whether a parsed command is a dry run (of the change it carries) (`isCloudDryRun`).
pub fn is_cloud_dry_run(command: &ParsedCloudCommand) -> bool {
    command.operation.name == CLOUD_DRY_RUN_OPERATION_NAME && command.dry_run_of.is_some()
}

/// A change: something the agent runs that is not a read (`isCloudChangeOperation`).
pub fn is_cloud_change_operation(operation: &CloudOperationSpec) -> bool {
    operation
        .kinds
        .iter()
        .any(|kind| kind.tier != ResourceCommandTier::Read)
}

/// The operation a word names exactly (canonical name or alias) (`getCloudOperation`).
pub fn get_cloud_operation(word: &str) -> Option<&'static CloudOperationSpec> {
    if word.is_empty() {
        return None;
    }
    CLOUD_OPERATIONS
        .iter()
        .find(|operation| operation.name == word || operation.aliases.contains(&word))
}

/// How an operation applies to this cloud and kind: the kind's own entry, else the cloud's `*`
/// entry (reads), else `None` (`getCloudOperationKind`).
pub fn get_cloud_operation_kind(
    operation: &'static CloudOperationSpec,
    provider: CloudProvider,
    kind: Option<&str>,
) -> Option<&'static CloudOperationKindSpec> {
    let mut any = None;
    for spec in operation.kinds {
        if spec.provider != provider {
            continue;
        }
        if kind.is_some_and(|kind| spec.kind == kind) {
            return Some(spec);
        }
        if spec.kind == "*" {
            any = Some(spec);
        }
    }
    any
}

/// The kinds of this cloud an operation supports, by name ("ECS service")
/// (`describeCloudOperationKinds`).
pub fn describe_cloud_operation_kinds(
    operation: &CloudOperationSpec,
    provider: CloudProvider,
) -> Vec<&'static str> {
    operation
        .kinds
        .iter()
        .filter(|spec| spec.provider == provider && spec.kind != "*")
        .map(|spec| {
            get_cloud_resource_kind(provider, Some(spec.kind))
                .map_or(spec.kind, |known| known.display_name)
        })
        .collect()
}

/// Whether an operation exists on this cloud at all (`isCloudOperationAvailable`).
pub fn is_cloud_operation_available(
    operation: &CloudOperationSpec,
    provider: CloudProvider,
) -> bool {
    operation.kinds.iter().any(|spec| spec.provider == provider)
}

// ---- The grammar ----------------------------------------------------------------------------

/// A flag's value, as the runner receives it ("none" stays a word) (`CloudParamValue`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloudParamValue {
    Number(u32),
    Word(String),
}

impl fmt::Display for CloudParamValue {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CloudParamValue::Number(number) => write!(formatter, "{number}"),
            CloudParamValue::Word(word) => formatter.write_str(word),
        }
    }
}

/// How the parsed command applies to its resource: the catalog's entry, or for a dry run the
/// Read that stands for the change it checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudCommandKind {
    pub provider: CloudProvider,
    pub kind: &'static str,
    pub tier: ResourceCommandTier,
    pub requires_human: bool,
    pub api_call: String,
    pub permissions: &'static [&'static str],
}

impl From<&CloudOperationKindSpec> for CloudCommandKind {
    fn from(spec: &CloudOperationKindSpec) -> Self {
        CloudCommandKind {
            provider: spec.provider,
            kind: spec.kind,
            tier: spec.tier,
            requires_human: spec.requires_human,
            api_call: spec.api_call.to_string(),
            permissions: spec.permissions,
        }
    }
}

/// One `cloud` command, read (`ParsedCloudCommand`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCloudCommand {
    pub operation: &'static CloudOperationSpec,
    pub provider: CloudProvider,
    /// The resource it names; `None` for whoami.
    pub resource: Option<ParsedCloudResource>,
    /// How the operation applies to that resource.
    pub kind_spec: CloudCommandKind,
    /// Each given flag's value by flag name (numbers for Integer flags).
    pub flags: BTreeMap<&'static str, CloudParamValue>,
    /// The canonical argv WITHOUT the program: operation, resource, flags in catalog order.
    pub canonical_args: Vec<String>,
    /// A dry run only: the change it checks, read by the same grammar.
    pub dry_run_of: Option<Box<ParsedCloudCommand>>,
}

// INTEGER_REGEX: /^(?:0|[1-9][0-9]{0,8})$/
fn read_whole_number(text: &str) -> Option<u32> {
    let is_one = text == "0" || (is_digits(text, 1, 9) && !text.starts_with('0'));
    if is_one {
        text.parse().ok()
    } else {
        None
    }
}

// VERSION_REGEX: /^[A-Za-z0-9._:$][A-Za-z0-9._:$-]{0,254}$/
fn is_version(text: &str) -> bool {
    let character = |c: char| c.is_ascii_alphanumeric() || "._:$-".contains(c);
    made_of(text, 1, CLOUD_MAX_VERSION_LENGTH, character) && !text.starts_with('-')
}

// SLOT_NAME_REGEX: /^[A-Za-z0-9][A-Za-z0-9-]{0,58}$/
fn is_slot_name(text: &str) -> bool {
    made_of(text, 1, 59, |c| c.is_ascii_alphanumeric() || c == '-') && !text.starts_with('-')
}

// SEARCH_TEXT_REGEX: /^[A-Za-z0-9 _.:/@=,+#()-]{1,128}$/
fn is_search_text(text: &str) -> bool {
    made_of(text, 1, CLOUD_MAX_SEARCH_TEXT_LENGTH, |c| {
        c.is_ascii_alphanumeric() || " _.:/@=,+#()-".contains(c)
    })
}

// FLAG_NAME_REGEX: /^[a-z][a-z0-9]*(?:-[a-z0-9]+)*$/
fn is_flag_name(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_lowercase())
        && text
            .split('-')
            .all(|part| !part.is_empty() && part.chars().all(is_lower_alnum))
}

fn applies_to_kind(param: &CloudParamSpec, kind: Option<&str>) -> bool {
    param
        .kinds
        .is_none_or(|kinds| kind.is_some_and(|kind| kinds.contains(&kind)))
}

/// "cloud scale-out RESOURCE --count N" for one operation (and kind, when known)
/// (`describeCloudOperationUsage`).
pub fn describe_cloud_operation_usage(
    operation: &CloudOperationSpec,
    kind: Option<&str>,
) -> String {
    let mut words: Vec<String> = vec![CLOUD_PROGRAM.to_string(), operation.name.to_string()];
    if operation.takes_resource {
        words.push("RESOURCE".to_string());
    }
    for flag in operation.flags {
        if kind.is_some() && !applies_to_kind(flag, kind) {
            continue;
        }
        let written = format!("--{} {}", flag.name, flag.value_label);
        words.push(
            if flag.required && (kind.is_some() || flag.kinds.is_none()) {
                written
            } else {
                format!("[{written}]")
            },
        );
    }
    words.join(" ")
}

fn describe_flags(operation: &CloudOperationSpec) -> String {
    if operation.flags.is_empty() {
        return format!("cloud {} takes no flags", operation.name);
    }
    let names: Vec<String> = operation
        .flags
        .iter()
        .map(|flag| format!("--{}", flag.name))
        .collect();
    format!("cloud {} takes {}", operation.name, join_words(&names))
}

fn operation_list(provider: CloudProvider) -> String {
    let names: Vec<&str> = CLOUD_OPERATIONS
        .iter()
        .filter(|operation| is_cloud_operation_available(operation, provider))
        .map(|operation| operation.name)
        .collect();
    format!(
        "the operations on {} are {}",
        provider.name(),
        names.join(", ")
    )
}

fn describe_unknown_operation(word: &str, provider: CloudProvider) -> String {
    let folded = word.to_lowercase();
    if get_cloud_operation(&folded).is_some() {
        return format!(
            "operations are lowercase: write {}, not {}",
            quote_cloud_word(&folded),
            quote_cloud_word(word)
        );
    }
    if matches!(word, "aws" | "az" | "gcloud") {
        return format!(
            "cloud is not the {word} CLI and never runs one: it runs one operation from a fixed catalog; {}",
            operation_list(provider)
        );
    }
    if let Some((_, reason)) = NEVER_OPERATIONS
        .iter()
        .find(|(words, _)| words.contains(&folded.as_str()))
    {
        return format!(
            "{} is not available: {reason}; {}",
            quote_cloud_word(word),
            operation_list(provider)
        );
    }
    if let Some((_, instead)) = ALIASES_OF_CHANGES
        .iter()
        .find(|(alias, _)| *alias == folded)
    {
        return format!(
            "{} is not a cloud operation; write {instead} instead",
            quote_cloud_word(word)
        );
    }
    format!(
        "{} is not a cloud operation; {}",
        quote_cloud_word(word),
        operation_list(provider)
    )
}

/// Why a value is not what the parameter takes; `None` when it is (`describeValueProblem`).
fn describe_value_problem(param: &CloudParamSpec, value: &str, shown_name: &str) -> Option<String> {
    match param.kind {
        CloudParamKind::Integer | CloudParamKind::Limit => {
            let is_limit = param.kind == CloudParamKind::Limit;
            if is_limit && value == "none" {
                return None;
            }
            let minimum = param.minimum.unwrap_or(0);
            let maximum = param.maximum.unwrap_or(CLOUD_MAX_COUNT);
            if read_whole_number(value).is_some_and(|number| number >= minimum && number <= maximum) {
                return None;
            }
            Some(format!(
                "{shown_name} must be a whole number from {minimum} to {maximum}{}, written without leading zeros (got {})",
                if is_limit { " or the word \"none\"" } else { "" },
                quote_cloud_word(value)
            ))
        }
        CloudParamKind::Version => (!is_version(value)).then(|| {
            format!(
                "{shown_name} must be one version or revision name of 1-{CLOUD_MAX_VERSION_LENGTH} letters, digits and . _ : $ - that does not start with \"-\" (got {})",
                quote_cloud_word(value)
            )
        }),
        CloudParamKind::SlotName => (!is_slot_name(value)).then(|| {
            format!(
                "{shown_name} must be a deployment slot's name: letters, digits and - (got {})",
                quote_cloud_word(value)
            )
        }),
        CloudParamKind::SearchText => (!is_search_text(value) || value.trim().is_empty()).then(|| {
            format!(
                "{shown_name} must be 1-{CLOUD_MAX_SEARCH_TEXT_LENGTH} letters, digits, spaces and . _ : / @ = , + # ( ) - \u{2014} no quotes, backslashes or query syntax (got {})",
                quote_cloud_word(value)
            )
        }),
    }
}

fn to_param_value(param: &CloudParamSpec, value: &str) -> CloudParamValue {
    let number = || {
        read_whole_number(value).map_or_else(
            || CloudParamValue::Word(value.to_string()),
            CloudParamValue::Number,
        )
    };
    match param.kind {
        CloudParamKind::Integer => number(),
        CloudParamKind::Limit if value != "none" => number(),
        _ => CloudParamValue::Word(value.to_string()),
    }
}

/// The flags of other tools a person may write out of a cloud CLI's habit: what a resource's id
/// already says, or whose credentials to use.
const FLAGS_OF_OTHER_TOOLS: &[&str] = &[
    "region",
    "profile",
    "role-arn",
    "subscription",
    "project",
    "account",
    "credentials",
    "endpoint-url",
];

/// Read one `cloud` argv (argv[0] is the program) for this cloud into one catalog operation on
/// one resource, or say why it is not one (`parseCloudCommand`). Total: anything malformed is
/// refused, never panicked on.
pub fn parse_cloud_command(
    provider: CloudProvider,
    argv: &[String],
) -> Result<ParsedCloudCommand, String> {
    let Some(program) = argv.first() else {
        return Err("empty command".to_string());
    };
    if program != CLOUD_PROGRAM {
        return Err(format!(
            "a cloud command starts with \"{CLOUD_PROGRAM}\" (got {})",
            quote_cloud_word(program)
        ));
    }
    let operation_word = argv.get(1).map_or("", String::as_str);
    if operation_word.is_empty() {
        return Err(format!(
            "name an operation: \"cloud <operation> RESOURCE [--flag value]\"; {}",
            operation_list(provider)
        ));
    }
    if operation_word.starts_with('-') {
        return Err(format!(
            "the operation comes right after \"cloud\", before any flag (got {}); {}",
            quote_cloud_word(operation_word),
            operation_list(provider)
        ));
    }
    if operation_word == CLOUD_DRY_RUN_OPERATION_NAME {
        return parse_cloud_dry_run(provider, argv);
    }
    let Some(operation) = get_cloud_operation(operation_word) else {
        return Err(describe_unknown_operation(operation_word, provider));
    };
    if !is_cloud_operation_available(operation, provider) {
        return Err(format!(
            "cloud {} is not available on {}; {}",
            operation.name,
            provider.name(),
            operation_list(provider)
        ));
    }
    let usage = format!("usage: {}", describe_cloud_operation_usage(operation, None));
    let mut raw_flags: Vec<(&'static CloudParamSpec, String)> = Vec::new();
    let mut resource_word: Option<&str> = None;
    let mut after_double_dash = false;
    let mut index = 2;
    while index < argv.len() {
        let word = argv.get(index).map_or("", String::as_str);
        index += 1;
        if !after_double_dash && word == "--" {
            after_double_dash = true;
            continue;
        }
        if !after_double_dash && word.starts_with('-') && word != "-" {
            let Some(after_dashes) = word.strip_prefix("--") else {
                return Err(format!(
                    "cloud takes long flags only, written like \"--count 4\" or \"--count=4\"; {} is not one ({}; {usage})",
                    quote_cloud_word(word),
                    describe_flags(operation)
                ));
            };
            let (raw_name, inline_value) = match after_dashes.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (after_dashes, None),
            };
            if !is_flag_name(raw_name) {
                let lower = raw_name.to_lowercase().replace('_', "-");
                let known = operation.flags.iter().find(|flag| flag.name == lower);
                return Err(match known {
                    Some(known) => format!(
                        "flags are lowercase words joined by dashes: write --{}, not {}",
                        known.name,
                        quote_cloud_word(&format!("--{raw_name}"))
                    ),
                    None => format!(
                        "{} is not a flag cloud knows ({}; {usage})",
                        quote_cloud_word(word),
                        describe_flags(operation)
                    ),
                });
            }
            let Some(flag) = operation.flags.iter().find(|flag| flag.name == raw_name) else {
                if raw_name == CLOUD_DRY_RUN_OPERATION_NAME {
                    return Err(if is_cloud_change_operation(operation) {
                        format!(
                            "a dry run is a command of its own: write \"cloud {CLOUD_DRY_RUN_OPERATION_NAME} {} RESOURCE ...\", the change exactly as it would run, without --{CLOUD_DRY_RUN_OPERATION_NAME}",
                            operation.name
                        )
                    } else {
                        format!(
                            "cloud {} changes nothing, so it has nothing to dry-run: run it without --{CLOUD_DRY_RUN_OPERATION_NAME}",
                            operation.name
                        )
                    });
                }
                if FLAGS_OF_OTHER_TOOLS.contains(&raw_name) {
                    return Err(format!(
                        "--{raw_name} is not available: the Cloud AI agent acts in its own account with its own role, and the resource's id already says where it is ({})",
                        describe_flags(operation)
                    ));
                }
                return Err(format!(
                    "{}, not --{raw_name} ({usage})",
                    describe_flags(operation)
                ));
            };
            if raw_flags.iter().any(|(given, _)| given.name == flag.name) {
                return Err(format!(
                    "--{} is given more than once; give each flag once ({usage})",
                    flag.name
                ));
            }
            let value = match inline_value {
                Some(value) => value.to_string(),
                None => {
                    let next = argv.get(index);
                    match next {
                        // Never take a flag-looking word as a value: it would skip that flag's check.
                        Some(next) if !next.starts_with('-') => {
                            index += 1;
                            next.clone()
                        }
                        _ => {
                            return Err(format!(
                                "--{} needs a value{} ({usage})",
                                flag.name,
                                next.map_or_else(String::new, |next| format!(
                                    ", but the next word is {}",
                                    quote_cloud_word(next)
                                ))
                            ))
                        }
                    }
                }
            };
            if value.is_empty() {
                return Err(format!("--{} needs a value ({usage})", flag.name));
            }
            if let Some(problem) = describe_value_problem(flag, &value, &format!("--{}", flag.name))
            {
                return Err(problem);
            }
            raw_flags.push((flag, value));
            continue;
        }
        // A positional word: the operation's one resource.
        if !operation.takes_resource {
            return Err(format!(
                "cloud {} takes no resource (got {}; {usage})",
                operation.name,
                quote_cloud_word(word)
            ));
        }
        if let Some(first) = resource_word {
            return Err(format!(
                "each cloud command names exactly one resource, but got {} and {} ({usage})",
                quote_cloud_word(first),
                quote_cloud_word(word)
            ));
        }
        resource_word = Some(word);
    }

    let mut resource: Option<ParsedCloudResource> = None;
    if operation.takes_resource {
        let Some(word) = resource_word else {
            return Err(format!(
                "cloud {} needs the resource's {}, as the account's inventory lists it ({usage})",
                operation.name,
                provider.resource_id_name()
            ));
        };
        resource = Some(
            parse_cloud_resource_id(provider, word)
                .map_err(|problem| format!("{problem} ({usage})"))?,
        );
    }
    let kind = resource.as_ref().and_then(|resource| resource.kind);
    let Some(kind_spec) = get_cloud_operation_kind(operation, provider, kind) else {
        let known = get_cloud_resource_kind(provider, kind);
        return Err(format!(
            "cloud {} is not available for {}: on {} it works on {}",
            operation.name,
            known.map_or_else(
                || "this resource".to_string(),
                |known| with_cloud_article(known.display_name)
            ),
            provider.name(),
            join_words(&describe_cloud_operation_kinds(operation, provider))
        ));
    };
    let mut flags: BTreeMap<&'static str, CloudParamValue> = BTreeMap::new();
    for (flag, value) in &raw_flags {
        if !applies_to_kind(flag, kind) {
            let known = get_cloud_resource_kind(provider, kind);
            return Err(format!(
                "--{} does not apply to {} ({usage})",
                flag.name,
                known.map_or_else(
                    || "this resource".to_string(),
                    |known| with_cloud_article(known.display_name)
                )
            ));
        }
        flags.insert(flag.name, to_param_value(flag, value));
    }
    for flag in operation.flags {
        if flag.required && applies_to_kind(flag, kind) && !flags.contains_key(flag.name) {
            return Err(format!(
                "cloud {} needs --{} {}: {} (usage: {})",
                operation.name,
                flag.name,
                flag.value_label,
                flag.description,
                describe_cloud_operation_usage(operation, kind)
            ));
        }
    }
    let mut canonical_args = vec![operation.name.to_string()];
    if let Some(resource) = &resource {
        canonical_args.push(resource.id.clone());
    }
    for flag in operation.flags {
        if let Some(value) = flags.get(flag.name) {
            canonical_args.push(format!("--{}", flag.name));
            canonical_args.push(value.to_string());
        }
    }
    Ok(ParsedCloudCommand {
        operation,
        provider,
        resource,
        kind_spec: CloudCommandKind::from(kind_spec),
        flags,
        canonical_args,
        dry_run_of: None,
    })
}

/// `cloud dry-run <change> RESOURCE [--flag value]...`: the change after "dry-run" read by the
/// same grammar (so it is refused for every reason the change would be), then wrapped as
/// [`CLOUD_DRY_RUN_OPERATION`], a Read whose canonical argv is "dry-run" and the change's own
/// (`parseCloudDryRun`).
fn parse_cloud_dry_run(
    provider: CloudProvider,
    argv: &[String],
) -> Result<ParsedCloudCommand, String> {
    let change_word = argv.get(2).map_or("", String::as_str);
    let usage = format!(
        "\"{CLOUD_PROGRAM} {CLOUD_DRY_RUN_OPERATION_NAME} <change> RESOURCE [--flag value]\", the change exactly as it would run"
    );
    if change_word.is_empty() {
        let changes: Vec<&str> = CLOUD_OPERATIONS
            .iter()
            .filter(|operation| {
                is_cloud_change_operation(operation)
                    && is_cloud_operation_available(operation, provider)
            })
            .map(|operation| operation.name)
            .collect();
        return Err(format!(
            "name the change to check: {usage}; the changes on {} are {}",
            provider.name(),
            changes.join(", ")
        ));
    }
    if change_word == CLOUD_DRY_RUN_OPERATION_NAME {
        return Err(format!(
            "a dry run checks one change, never another dry run: {usage}"
        ));
    }
    if change_word.starts_with('-') {
        return Err(format!(
            "the change comes right after \"{CLOUD_DRY_RUN_OPERATION_NAME}\", before any flag (got {}): {usage}",
            quote_cloud_word(change_word)
        ));
    }
    let mut change_argv = vec![CLOUD_PROGRAM.to_string()];
    change_argv.extend(argv.iter().skip(2).cloned());
    let changed = parse_cloud_command(provider, &change_argv)
        .map_err(|problem| format!("the dry run's change is refused: {problem}"))?;
    if !is_cloud_change_operation(changed.operation) || changed.resource.is_none() {
        return Err(format!(
            "cloud {} changes nothing, so it has nothing to dry-run: run it as it is",
            changed.operation.name
        ));
    }
    let mut canonical_args = vec![CLOUD_DRY_RUN_OPERATION_NAME.to_string()];
    canonical_args.extend(changed.canonical_args.iter().cloned());
    Ok(ParsedCloudCommand {
        operation: &CLOUD_DRY_RUN_OPERATION,
        provider,
        resource: changed.resource.clone(),
        kind_spec: CloudCommandKind {
            provider,
            kind: changed.kind_spec.kind,
            tier: ResourceCommandTier::Read,
            requires_human: false,
            api_call: format!(
                "no call that changes anything: the agent stops before {}",
                changed.kind_spec.api_call
            ),
            permissions: changed.kind_spec.permissions,
        },
        flags: changed.flags.clone(),
        canonical_args,
        dry_run_of: Some(Box::new(changed)),
    })
}

/// An Integer flag's value, or its default when it was not given (`getCloudIntegerFlag`).
pub fn get_cloud_integer_flag(command: &ParsedCloudCommand, name: &str) -> Option<u32> {
    if let Some(CloudParamValue::Number(number)) = command.flags.get(name) {
        return Some(*number);
    }
    command
        .operation
        .flags
        .iter()
        .find(|flag| flag.name == name)
        .and_then(|flag| flag.default_value)
}

// ---- What a change replaced, and how it is undone -------------------------------------------

/// The line the agent starts a change's output with: the value the change replaced, as a JSON
/// object of strings (`{"count":"2"}`). The server reads it back to build the change's exact
/// undo; only the FIRST line is read.
pub const CLOUD_REPLACED_VALUE_PREFIX: &str = "oneuptime-replaced-value: ";

/// Whether a replaced value of this key has its pattern (`REPLACED_VALUE_PATTERNS`).
fn is_replaced_value(key: &str, value: &str) -> bool {
    match key {
        // /^(?:0|[1-9][0-9]{0,8})$/
        "count" => read_whole_number(value).is_some(),
        "version" => is_version(value),
        // /^(?:none|[1-9][0-9]{0,8})$/
        "value" => value == "none" || (read_whole_number(value).is_some() && value != "0"),
        // /^[a-z][a-z-]{0,31}$/
        "state" => {
            made_of(value, 1, 32, |c| c.is_ascii_lowercase() || c == '-')
                && value.starts_with(|c: char| c.is_ascii_lowercase())
        }
        // /^[A-Za-z0-9._:/-]{1,255}$/
        "primary" => made_of(value, 1, 255, |c| {
            c.is_ascii_alphanumeric() || "._:/-".contains(c)
        }),
        _ => false,
    }
}

/// The replaced-value line for these values (`formatCloudReplacedValue`): only the known keys
/// whose values have their pattern, in key order.
pub fn format_cloud_replaced_value(values: &BTreeMap<String, String>) -> String {
    let clean: Vec<String> = values
        .iter()
        .filter(|(key, value)| is_replaced_value(key, value))
        .map(|(key, value)| format!("{}:{}", json_string(key), json_string(value)))
        .collect();
    format!("{CLOUD_REPLACED_VALUE_PREFIX}{{{}}}", clean.join(","))
}

/// The line a dry run's output starts with: its verdict (`CLOUD_DRY_RUN_PREFIX`).
pub const CLOUD_DRY_RUN_PREFIX: &str = "oneuptime-dry-run: ";

/// What a dry run found (`CloudDryRunVerdict`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudDryRunVerdict {
    /// Nothing would stop the change; the replaced-value line follows.
    WouldRun,
    /// Something would; the reason follows.
    WouldBeRefused,
}

impl CloudDryRunVerdict {
    pub const fn as_str(self) -> &'static str {
        match self {
            CloudDryRunVerdict::WouldRun => "would-run",
            CloudDryRunVerdict::WouldBeRefused => "would-be-refused",
        }
    }
}

/// The verdict line (`formatCloudDryRunVerdict`).
pub fn format_cloud_dry_run_verdict(verdict: CloudDryRunVerdict) -> String {
    format!(
        "{CLOUD_DRY_RUN_PREFIX}{{\"verdict\":\"{}\"}}",
        verdict.as_str()
    )
}

/// The longest first line the server reads a replaced value or a dry run's verdict from
/// (`MAX_REPLACED_VALUE_LINE_LENGTH`), in UTF-16 code units.
const MAX_REPLACED_VALUE_LINE_LENGTH: usize = 2048;

/// The JSON object on the first line of `output` after `prefix`, when that line starts with it,
/// fits [`MAX_REPLACED_VALUE_LINE_LENGTH`] and holds one. Read with `find`, never a regex over
/// the output.
fn first_line_object(output: &str, prefix: &str) -> Option<Map<String, Value>> {
    let rest = output.strip_prefix(prefix)?;
    let line = rest
        .split_once('\n')
        .map_or(rest, |(line, _)| line)
        .trim_end_matches(is_js_whitespace);
    if utf16_len(line) > MAX_REPLACED_VALUE_LINE_LENGTH {
        return None;
    }
    match serde_json::from_str(line) {
        Ok(Value::Object(object)) => Some(object),
        _ => None,
    }
}

/// The value a change's output says it replaced (`readCloudReplacedValue`): its first line,
/// when that is the replaced-value line, as the known keys whose values have their pattern;
/// nothing otherwise.
pub fn read_cloud_replaced_value(output: &str) -> BTreeMap<String, String> {
    first_line_object(output, CLOUD_REPLACED_VALUE_PREFIX)
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| match value {
            Value::String(value) if is_replaced_value(&key, &value) => Some((key, value)),
            _ => None,
        })
        .collect()
}

/// A dry run's verdict, from its output's first line (`readCloudDryRunVerdict`); none when the
/// output is not a dry run's, or cannot be read.
pub fn read_cloud_dry_run_verdict(output: &str) -> Option<CloudDryRunVerdict> {
    match first_line_object(output, CLOUD_DRY_RUN_PREFIX)?
        .get("verdict")
        .and_then(Value::as_str)?
    {
        "would-run" => Some(CloudDryRunVerdict::WouldRun),
        "would-be-refused" => Some(CloudDryRunVerdict::WouldBeRefused),
        _ => None,
    }
}

/// A dry run's output without its verdict line (`withoutCloudDryRunVerdict`): what is left starts
/// with the replaced-value line when the change would run.
pub fn without_cloud_dry_run_verdict(output: &str) -> &str {
    if !output.starts_with(CLOUD_DRY_RUN_PREFIX) {
        return output;
    }
    output.split_once('\n').map_or("", |(_, rest)| rest)
}

/// The line `cloud whoami` starts its output with: whether a change can run as the agent is set
/// up (`CLOUD_WRITE_PATH_PREFIX`).
pub const CLOUD_WRITE_PATH_PREFIX: &str = "oneuptime-write-path: ";

/// Whether the agent's changes can run (`CloudWritePathState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudWritePathState {
    /// The agent may sign in as its write role, identity or account.
    Usable,
    /// It has none: its changes run as its own identity.
    Unset,
    /// Every change fails.
    Unusable,
}

/// Why every change fails (`CloudWritePathProblem`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudWritePathProblem {
    /// The cloud refused it the role, identity or token.
    CannotSignIn,
    /// Its setting names no role, identity or account.
    UnreadableSetting,
    /// It names one of another account, subscription or project than the one the agent serves.
    AnotherAccount,
}

/// What `cloud whoami` reports of the write path (`CloudWritePath`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloudWritePath {
    pub state: CloudWritePathState,
    /// Only for an unusable one: why every change fails.
    pub problem: Option<CloudWritePathProblem>,
}

/// The write-path line (`formatCloudWritePath`).
pub fn format_cloud_write_path(path: CloudWritePath) -> String {
    let state = match path.state {
        CloudWritePathState::Usable => "usable",
        CloudWritePathState::Unset => "unset",
        CloudWritePathState::Unusable => "unusable",
    };
    if path.state != CloudWritePathState::Unusable {
        return format!("{CLOUD_WRITE_PATH_PREFIX}{{\"state\":\"{state}\"}}");
    }
    let problem = match path.problem.unwrap_or(CloudWritePathProblem::CannotSignIn) {
        CloudWritePathProblem::CannotSignIn => "cannot-sign-in",
        CloudWritePathProblem::UnreadableSetting => "unreadable-setting",
        CloudWritePathProblem::AnotherAccount => "another-account",
    };
    format!("{CLOUD_WRITE_PATH_PREFIX}{{\"state\":\"{state}\",\"problem\":\"{problem}\"}}")
}

/// How a change is undone (`CloudUndoResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloudUndoResult {
    /// The argv (program included) that puts the resource back.
    Command(Vec<String>),
    /// The change has nothing to undo (a restart, a reboot).
    Nothing(String),
    /// It could be undone, but the output did not report what it replaced.
    Unknown(String),
}

/// The command that undoes a change, from the catalog's inverse and the value the change's
/// output reported it replaced (`getCloudUndoCommand`). A change whose replaced value is missing
/// cannot be undone exactly, which is said rather than guessed.
pub fn get_cloud_undo_command(
    command: &ParsedCloudCommand,
    replaced: &BTreeMap<String, String>,
) -> CloudUndoResult {
    let operation = command.operation;
    if !is_cloud_change_operation(operation) {
        return CloudUndoResult::Nothing(format!("cloud {} changes nothing", operation.name));
    }
    let (Some(undo), Some(resource)) = (operation.undo, command.resource.as_ref()) else {
        return CloudUndoResult::Nothing(format!(
            "cloud {}: {}",
            operation.name,
            if operation.undo_note.is_empty() {
                "nothing to undo"
            } else {
                operation.undo_note
            }
        ));
    };
    // An inverse that does not work on this kind (an RDS instance is started here, never stopped).
    let inverse = get_cloud_operation(undo.operation);
    if inverse
        .and_then(|inverse| get_cloud_operation_kind(inverse, command.provider, resource.kind))
        .is_none()
    {
        let known = get_cloud_resource_kind(command.provider, resource.kind);
        return CloudUndoResult::Nothing(format!(
            "cloud {} does not work on {}, so cloud {} has nothing to undo here: a person puts it back",
            undo.operation,
            known.map_or_else(|| "this resource".to_string(), |known| with_cloud_article(known.display_name)),
            operation.name
        ));
    }
    let mut argv = vec![
        CLOUD_PROGRAM.to_string(),
        undo.operation.to_string(),
        resource.id.clone(),
    ];
    if let (Some(value_flag), Some(value_key)) = (undo.value_flag, undo.value_key) {
        match replaced.get(value_key) {
            None => {
                // roll-back-service on a slot swap needs no version: the same swap undoes it.
                if !(operation.name == "roll-back-service" && resource.kind == Some("app-service"))
                {
                    return CloudUndoResult::Unknown(format!(
                        "cloud {} did not report the {value_key} it replaced, so it cannot be undone exactly",
                        operation.name
                    ));
                }
            }
            Some(value) => {
                argv.push(format!("--{value_flag}"));
                argv.push(value.clone());
            }
        }
    }
    for name in undo.keep_flags {
        if let Some(value) = command.flags.get(name) {
            argv.push(format!("--{name}"));
            argv.push(value.to_string());
        }
    }
    // The policy's canonical order, so the undo reads like any other command.
    match parse_cloud_command(command.provider, &argv) {
        Ok(reparsed) => {
            let mut undo_argv = vec![CLOUD_PROGRAM.to_string()];
            undo_argv.extend(reparsed.canonical_args);
            CloudUndoResult::Command(undo_argv)
        }
        Err(problem) => CloudUndoResult::Unknown(format!(
            "the undo of cloud {} could not be written: {problem}",
            operation.name
        )),
    }
}

// ---- Guides ---------------------------------------------------------------------------------

fn operation_bullet(operation: &CloudOperationSpec, provider: CloudProvider) -> String {
    let kinds = describe_cloud_operation_kinds(operation, provider);
    format!(
        "- `{}`: {}{}.",
        describe_cloud_operation_usage(operation, None),
        operation.summary,
        if kinds.is_empty() {
            String::new()
        } else {
            format!(" ({})", join_words(&kinds))
        }
    )
}

/// The read cheat-sheet for the investigation tool, for one cloud (`getCloudReadCommandGuide`).
pub fn get_cloud_read_command_guide(provider: CloudProvider) -> String {
    let mut lines = vec![format!(
        "- `cloud` runs one operation from a fixed catalog on this {} account \u{2014} never an aws, az or gcloud command: `cloud <operation> RESOURCE [--flag value]`, long flags only, each flag once. RESOURCE is one resource's {}, exactly as the account's inventory lists it (query_cloud_resource finds it).",
        provider.name(),
        provider.resource_id_name()
    )];
    lines.extend(
        CLOUD_OPERATIONS
            .iter()
            .filter(|operation| {
                !is_cloud_change_operation(operation)
                    && is_cloud_operation_available(operation, provider)
            })
            .map(|operation| operation_bullet(operation, provider)),
    );
    lines.push(
        "- The reads run on OneUptime through the account's read-only connection and are live; whoami asks the Cloud AI agent."
            .to_string(),
    );
    lines.push(format!(
        "- `cloud {CLOUD_DRY_RUN_OPERATION_NAME} <change> RESOURCE [--flag value]`: {}. It asks the Cloud AI agent and changes nothing: it says whether the change would run, the value it would replace and how it would be undone.",
        CLOUD_DRY_RUN_OPERATION.summary
    ));
    lines.join("\n")
}

/// The write cheat-sheet for the remediation tools, for one cloud: every change, the kinds it
/// works on with their tiers, how it is undone, and what never changes
/// (`getCloudWriteCommandGuide`).
pub fn get_cloud_write_command_guide(provider: CloudProvider) -> String {
    let mut lines: Vec<String> = Vec::new();
    for operation in CLOUD_OPERATIONS {
        if !is_cloud_change_operation(operation) {
            continue;
        }
        let kinds: Vec<String> = operation
            .kinds
            .iter()
            .filter(|spec| spec.provider == provider)
            .map(|spec| {
                let name = get_cloud_resource_kind(provider, Some(spec.kind))
                    .map_or(spec.kind, |known| known.display_name);
                let tier = if spec.requires_human {
                    "always needs a person"
                } else if spec.tier == ResourceCommandTier::SafeWrite {
                    "safe"
                } else {
                    "riskier"
                };
                format!("{name}: {tier}")
            })
            .collect();
        if kinds.is_empty() {
            continue;
        }
        let undo = match operation.undo {
            Some(undo) => format!(
                "undone with cloud {}{}",
                undo.operation,
                undo.value_flag.map_or_else(String::new, |flag| format!(
                    " --{flag} <the replaced value>"
                ))
            ),
            None => operation.undo_note.to_string(),
        };
        lines.push(format!(
            "- `{}`: {} ({}; {undo}).",
            describe_cloud_operation_usage(operation, None),
            operation.summary,
            kinds.join("; ")
        ));
    }
    lines.push(
        "- Each change names exactly one resource the account's inventory lists. The agent reads the value it replaces first and reports it, so a failed fix rolls back exactly."
            .to_string(),
    );
    lines.push(format!(
        "- Before you propose or make a change, check it with `cloud {CLOUD_DRY_RUN_OPERATION_NAME} <change> RESOURCE [--flag value]`, a read that changes nothing: the agent says whether it would run, the value it would replace and how it would be undone."
    ));
    lines.push(
        "- Never, even with approval: deleting or terminating anything, IAM, security groups and firewall rules, secrets and keys, storage and database contents, instance types, snapshots and restores, purging a queue, a group's minimum or maximum, and anything not listed here."
            .to_string(),
    );
    lines.join("\n")
}

// ---- The catalog itself ---------------------------------------------------------------------
//
// Node's CLOUD_RESOURCE_KINDS, CLOUD_OPERATIONS, NEVER_OPERATIONS and ALIASES_OF_CHANGES, entry
// for entry (tests/node_parity.rs holds every one of them to the TypeScript catalog). Order is the
// guides' order: the reads first, then the changes from the safest up, the three a person always
// approves last.

pub static CLOUD_RESOURCE_KINDS: &[CloudResourceKindSpec] = &[
    CloudResourceKindSpec {
        provider: CloudProvider::Aws,
        kind: "ecs-service",
        display_name: "ECS service",
    },
    CloudResourceKindSpec {
        provider: CloudProvider::Aws,
        kind: "ec2-instance",
        display_name: "EC2 instance",
    },
    CloudResourceKindSpec {
        provider: CloudProvider::Aws,
        kind: "rds-instance",
        display_name: "RDS instance",
    },
    CloudResourceKindSpec {
        provider: CloudProvider::Aws,
        kind: "rds-cluster",
        display_name: "Aurora cluster",
    },
    CloudResourceKindSpec {
        provider: CloudProvider::Aws,
        kind: "autoscaling-group",
        display_name: "Auto Scaling group",
    },
    CloudResourceKindSpec {
        provider: CloudProvider::Aws,
        kind: "lambda-function",
        display_name: "Lambda function",
    },
    CloudResourceKindSpec {
        provider: CloudProvider::Aws,
        kind: "lambda-alias",
        display_name: "Lambda alias",
    },
    CloudResourceKindSpec {
        provider: CloudProvider::Aws,
        kind: "sqs-queue",
        display_name: "SQS queue",
    },
    CloudResourceKindSpec {
        provider: CloudProvider::Aws,
        kind: "elb-target-group",
        display_name: "target group",
    },
    CloudResourceKindSpec {
        provider: CloudProvider::Aws,
        kind: "elb-load-balancer",
        display_name: "load balancer",
    },
    CloudResourceKindSpec {
        provider: CloudProvider::Aws,
        kind: "apprunner-service",
        display_name: "App Runner service",
    },
    CloudResourceKindSpec {
        provider: CloudProvider::Aws,
        kind: "beanstalk-environment",
        display_name: "Elastic Beanstalk environment",
    },
    CloudResourceKindSpec {
        provider: CloudProvider::Azure,
        kind: "app-service",
        display_name: "App Service or Function App",
    },
    CloudResourceKindSpec {
        provider: CloudProvider::Azure,
        kind: "app-service-plan",
        display_name: "App Service plan",
    },
    CloudResourceKindSpec {
        provider: CloudProvider::Azure,
        kind: "container-app",
        display_name: "Container App",
    },
    CloudResourceKindSpec {
        provider: CloudProvider::Azure,
        kind: "container-group",
        display_name: "container group",
    },
    CloudResourceKindSpec {
        provider: CloudProvider::Azure,
        kind: "virtual-machine",
        display_name: "virtual machine",
    },
    CloudResourceKindSpec {
        provider: CloudProvider::Azure,
        kind: "vm-scale-set",
        display_name: "VM scale set",
    },
    CloudResourceKindSpec {
        provider: CloudProvider::Azure,
        kind: "postgresql-flexible-server",
        display_name: "PostgreSQL flexible server",
    },
    CloudResourceKindSpec {
        provider: CloudProvider::Azure,
        kind: "mysql-flexible-server",
        display_name: "MySQL flexible server",
    },
    CloudResourceKindSpec {
        provider: CloudProvider::Azure,
        kind: "sql-failover-group",
        display_name: "SQL failover group",
    },
    CloudResourceKindSpec {
        provider: CloudProvider::Gcp,
        kind: "compute-instance",
        display_name: "Compute Engine VM",
    },
    CloudResourceKindSpec {
        provider: CloudProvider::Gcp,
        kind: "cloud-run-service",
        display_name: "Cloud Run service",
    },
    CloudResourceKindSpec {
        provider: CloudProvider::Gcp,
        kind: "managed-instance-group",
        display_name: "managed instance group",
    },
    CloudResourceKindSpec {
        provider: CloudProvider::Gcp,
        kind: "cloud-sql-instance",
        display_name: "Cloud SQL instance",
    },
    CloudResourceKindSpec {
        provider: CloudProvider::Gcp,
        kind: "app-engine-service",
        display_name: "App Engine service",
    },
];

pub static CLOUD_OPERATIONS: &[CloudOperationSpec] = &[
    CloudOperationSpec {
        name: "describe",
        aliases: &[],
        runs_on: CloudOperationRunsOn::Server,
        summary: "shows the resource's live settings and status",
        takes_resource: true,
        kinds: &[
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "ecs-service", tier: READ, requires_human: false, api_call: "ECS DescribeServices", permissions: &["ecs:DescribeServices"] },
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "ec2-instance", tier: READ, requires_human: false, api_call: "EC2 DescribeInstances and DescribeInstanceStatus", permissions: &["ec2:DescribeInstances", "ec2:DescribeInstanceStatus"] },
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "rds-instance", tier: READ, requires_human: false, api_call: "RDS DescribeDBInstances", permissions: &["rds:DescribeDBInstances"] },
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "rds-cluster", tier: READ, requires_human: false, api_call: "RDS DescribeDBClusters", permissions: &["rds:DescribeDBClusters"] },
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "autoscaling-group", tier: READ, requires_human: false, api_call: "Auto Scaling DescribeAutoScalingGroups", permissions: &["autoscaling:DescribeAutoScalingGroups"] },
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "lambda-function", tier: READ, requires_human: false, api_call: "Lambda GetFunctionConfiguration and GetFunctionConcurrency", permissions: &["lambda:GetFunctionConfiguration", "lambda:GetFunctionConcurrency"] },
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "lambda-alias", tier: READ, requires_human: false, api_call: "Lambda GetAlias, and its function's GetFunctionConfiguration and GetFunctionConcurrency", permissions: &["lambda:GetAlias", "lambda:GetFunctionConfiguration", "lambda:GetFunctionConcurrency"] },
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "sqs-queue", tier: READ, requires_human: false, api_call: "SQS GetQueueAttributes", permissions: &["sqs:GetQueueAttributes"] },
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "elb-target-group", tier: READ, requires_human: false, api_call: "Elastic Load Balancing DescribeTargetGroups", permissions: &["elasticloadbalancing:DescribeTargetGroups"] },
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "elb-load-balancer", tier: READ, requires_human: false, api_call: "Elastic Load Balancing DescribeLoadBalancers", permissions: &["elasticloadbalancing:DescribeLoadBalancers"] },
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "*", tier: READ, requires_human: false, api_call: "OneUptime's stored copy from the account's last read, marked NOT LIVE: AWS has no one call for every kind", permissions: &[] },
            CloudOperationKindSpec { provider: CloudProvider::Azure, kind: "*", tier: READ, requires_human: false, api_call: "Azure Resource Manager GET of the resource (with its instance view for a VM), or Resource Graph for a kind without one", permissions: &["*/read"] },
            CloudOperationKindSpec { provider: CloudProvider::Gcp, kind: "*", tier: READ, requires_human: false, api_call: "Cloud Asset Inventory's current record of the resource", permissions: &["cloudasset.assets.searchAllResources"] },
        ],
        flags: &[],
        undo: None,
        undo_note: "",
    },
    CloudOperationSpec {
        name: "recent-events",
        aliases: &["events"],
        runs_on: CloudOperationRunsOn::Server,
        summary: "lists what the platform did to the resource lately: deployments and service events, RDS events, scaling activities, resource health and activity log entries",
        takes_resource: true,
        kinds: &[
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "*", tier: READ, requires_human: false, api_call: "ECS DescribeServices events, RDS DescribeEvents, Auto Scaling DescribeScalingActivities, or CloudTrail LookupEvents for anything else", permissions: &["ecs:DescribeServices", "rds:DescribeEvents", "autoscaling:DescribeScalingActivities", "cloudtrail:LookupEvents"] },
            CloudOperationKindSpec { provider: CloudProvider::Azure, kind: "*", tier: READ, requires_human: false, api_call: "Azure Resource Health availability and the Activity Log of the resource", permissions: &["Microsoft.ResourceHealth/availabilityStatuses/read", "Microsoft.Insights/eventtypes/values/read"] },
            CloudOperationKindSpec { provider: CloudProvider::Gcp, kind: "*", tier: READ, requires_human: false, api_call: "the resource's Admin Activity audit log entries", permissions: &["logging.logEntries.list"] },
        ],
        flags: &[CloudParamSpec { name: "hours", kind: CloudParamKind::Integer, value_label: "N", description: "the last N hours (1-72, default 6)", minimum: Some(1), maximum: Some(72), default_value: Some(6), required: false, kinds: None }, CloudParamSpec { name: "limit", kind: CloudParamKind::Integer, value_label: "N", description: "at most N rows (1-200, default 50)", minimum: Some(1), maximum: Some(200), default_value: Some(50), required: false, kinds: None }],
        undo: None,
        undo_note: "",
    },
    CloudOperationSpec {
        name: "target-health",
        aliases: &[],
        runs_on: CloudOperationRunsOn::Server,
        summary: "shows which backends a load balancer counts as healthy, and why the others are not",
        takes_resource: true,
        kinds: &[
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "elb-target-group", tier: READ, requires_human: false, api_call: "Elastic Load Balancing DescribeTargetHealth of the target group", permissions: &["elasticloadbalancing:DescribeTargetHealth"] },
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "elb-load-balancer", tier: READ, requires_human: false, api_call: "Elastic Load Balancing DescribeTargetGroups and DescribeTargetHealth of each of its target groups", permissions: &["elasticloadbalancing:DescribeTargetGroups", "elasticloadbalancing:DescribeTargetHealth"] },
        ],
        flags: &[],
        undo: None,
        undo_note: "",
    },
    CloudOperationSpec {
        name: "quota-usage",
        aliases: &["quotas"],
        runs_on: CloudOperationRunsOn::Server,
        summary: "shows the account's usage against its limits for the resource's service, in the resource's Region",
        takes_resource: true,
        kinds: &[
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "*", tier: READ, requires_human: false, api_call: "Service Quotas ListServiceQuotas for the resource's service, with each quota's usage metric from CloudWatch", permissions: &["servicequotas:ListServiceQuotas", "cloudwatch:GetMetricData"] },
            CloudOperationKindSpec { provider: CloudProvider::Azure, kind: "*", tier: READ, requires_human: false, api_call: "the Compute usages of the resource's location", permissions: &["Microsoft.Compute/locations/usages/read"] },
            CloudOperationKindSpec { provider: CloudProvider::Gcp, kind: "*", tier: READ, requires_human: false, api_call: "Cloud Monitoring's quota usage and limit series for the resource's region", permissions: &["monitoring.timeSeries.list"] },
        ],
        flags: &[CloudParamSpec { name: "limit", kind: CloudParamKind::Integer, value_label: "N", description: "at most N rows (1-200, default 50)", minimum: Some(1), maximum: Some(200), default_value: Some(50), required: false, kinds: None }],
        undo: None,
        undo_note: "",
    },
    CloudOperationSpec {
        name: "read-logs",
        aliases: &["logs"],
        runs_on: CloudOperationRunsOn::Server,
        summary: "shows the resource's recent log lines, newest first, optionally only those containing --filter; off until someone lets AI read the account's logs",
        takes_resource: true,
        kinds: &[
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "lambda-function", tier: READ, requires_human: false, api_call: "CloudWatch Logs FilterLogEvents on the function's log group", permissions: &["lambda:GetFunctionConfiguration", "logs:FilterLogEvents"] },
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "lambda-alias", tier: READ, requires_human: false, api_call: "CloudWatch Logs FilterLogEvents on its function's log group", permissions: &["lambda:GetFunctionConfiguration", "logs:FilterLogEvents"] },
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "ecs-service", tier: READ, requires_human: false, api_call: "CloudWatch Logs FilterLogEvents on the log groups its task definition names", permissions: &["ecs:DescribeServices", "ecs:DescribeTaskDefinition", "logs:FilterLogEvents"] },
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "rds-instance", tier: READ, requires_human: false, api_call: "CloudWatch Logs FilterLogEvents on the instance's exported log groups", permissions: &["logs:DescribeLogGroups", "logs:FilterLogEvents"] },
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "rds-cluster", tier: READ, requires_human: false, api_call: "CloudWatch Logs FilterLogEvents on the cluster's exported log groups", permissions: &["logs:DescribeLogGroups", "logs:FilterLogEvents"] },
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "*", tier: READ, requires_human: false, api_call: "CloudWatch Logs FilterLogEvents on a log group named by its ARN", permissions: &["logs:FilterLogEvents"] },
            CloudOperationKindSpec { provider: CloudProvider::Azure, kind: "*", tier: READ, requires_human: false, api_call: "a resource-centric Log Analytics query of the resource's logs", permissions: &["Microsoft.Insights/logs/*/read"] },
            CloudOperationKindSpec { provider: CloudProvider::Gcp, kind: "*", tier: READ, requires_human: false, api_call: "Cloud Logging entries.list for the resource", permissions: &["logging.logEntries.list"] },
        ],
        flags: &[CloudParamSpec { name: "filter", kind: CloudParamKind::SearchText, value_label: "TEXT", description: "only lines containing TEXT (1-128 letters, digits, spaces and . _ : / @ = , + # ( ) -)", minimum: None, maximum: None, default_value: None, required: false, kinds: None }, CloudParamSpec { name: "minutes", kind: CloudParamKind::Integer, value_label: "N", description: "the last N minutes (1-1440, default 60)", minimum: Some(1), maximum: Some(1440), default_value: Some(60), required: false, kinds: None }, CloudParamSpec { name: "limit", kind: CloudParamKind::Integer, value_label: "N", description: "at most N rows (1-200, default 50)", minimum: Some(1), maximum: Some(200), default_value: Some(50), required: false, kinds: None }],
        undo: None,
        undo_note: "",
    },
    CloudOperationSpec {
        name: "whoami",
        aliases: &[],
        runs_on: CloudOperationRunsOn::Agent,
        summary: "shows the account the Cloud AI agent acts in, the operations its role allows and whether it may change anything",
        takes_resource: false,
        kinds: &[
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "*", tier: READ, requires_human: false, api_call: "STS GetCallerIdentity", permissions: &[] },
            CloudOperationKindSpec { provider: CloudProvider::Azure, kind: "*", tier: READ, requires_human: false, api_call: "Azure Resource Manager GET of the subscription", permissions: &["Microsoft.Resources/subscriptions/read"] },
            CloudOperationKindSpec { provider: CloudProvider::Gcp, kind: "*", tier: READ, requires_human: false, api_call: "the metadata server's project and service account", permissions: &[] },
        ],
        flags: &[],
        undo: None,
        undo_note: "",
    },
    CloudOperationSpec {
        name: "restart-service",
        aliases: &[],
        runs_on: CloudOperationRunsOn::Agent,
        summary: "restarts the service on the version it runs now: a new ECS deployment (a rolling replacement), an App Runner redeploy while it deploys its source's every new version on its own, an Elastic Beanstalk environment's app servers, an App Service, Function App or Container App revision restart, or a container group's containers",
        takes_resource: true,
        kinds: &[
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "ecs-service", tier: SAFE, requires_human: false, api_call: "ecs:UpdateService with forceNewDeployment", permissions: &["ecs:UpdateService", "ecs:DescribeServices"] },
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "apprunner-service", tier: RISKY, requires_human: false, api_call: "apprunner:StartDeployment (a redeploy of the version it runs, automatic deployments on)", permissions: &["apprunner:StartDeployment", "apprunner:DescribeService"] },
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "beanstalk-environment", tier: RISKY, requires_human: false, api_call: "elasticbeanstalk:RestartAppServer (every instance's app server, on the version it runs)", permissions: &["elasticbeanstalk:RestartAppServer", "elasticbeanstalk:DescribeEnvironments"] },
            CloudOperationKindSpec { provider: CloudProvider::Azure, kind: "app-service", tier: RISKY, requires_human: false, api_call: "Microsoft.Web/sites restart", permissions: &["Microsoft.Web/sites/restart/action", "Microsoft.Web/sites/read"] },
            CloudOperationKindSpec { provider: CloudProvider::Azure, kind: "container-app", tier: RISKY, requires_human: false, api_call: "Microsoft.App/containerApps revision restart of its latest ready revision", permissions: &["Microsoft.App/containerApps/revisions/restart/action", "Microsoft.App/containerApps/read"] },
            CloudOperationKindSpec { provider: CloudProvider::Azure, kind: "container-group", tier: RISKY, requires_human: false, api_call: "Microsoft.ContainerInstance/containerGroups restart (its containers, in place)", permissions: &["Microsoft.ContainerInstance/containerGroups/restart/action", "Microsoft.ContainerInstance/containerGroups/read"] },
        ],
        flags: &[],
        undo: None,
        undo_note: "nothing to undo: the same version runs again",
    },
    CloudOperationSpec {
        name: "start-instance",
        aliases: &[],
        runs_on: CloudOperationRunsOn::Agent,
        summary: "starts a stopped instance, virtual machine or container group",
        takes_resource: true,
        kinds: &[
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "ec2-instance", tier: SAFE, requires_human: false, api_call: "ec2:StartInstances", permissions: &["ec2:StartInstances", "ec2:DescribeInstances"] },
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "rds-instance", tier: SAFE, requires_human: false, api_call: "rds:StartDBInstance", permissions: &["rds:StartDBInstance", "rds:DescribeDBInstances"] },
            CloudOperationKindSpec { provider: CloudProvider::Azure, kind: "virtual-machine", tier: SAFE, requires_human: false, api_call: "Microsoft.Compute/virtualMachines start", permissions: &["Microsoft.Compute/virtualMachines/start/action", "Microsoft.Compute/virtualMachines/read"] },
            CloudOperationKindSpec { provider: CloudProvider::Azure, kind: "container-group", tier: SAFE, requires_human: false, api_call: "Microsoft.ContainerInstance/containerGroups start", permissions: &["Microsoft.ContainerInstance/containerGroups/start/action", "Microsoft.ContainerInstance/containerGroups/read"] },
            CloudOperationKindSpec { provider: CloudProvider::Gcp, kind: "compute-instance", tier: SAFE, requires_human: false, api_call: "compute.instances.start", permissions: &["compute.instances.start", "compute.instances.get"] },
        ],
        flags: &[],
        undo: Some(CloudUndoSpec { operation: "stop-instance", value_flag: None, value_key: None, keep_flags: &[] }),
        undo_note: "",
    },
    CloudOperationSpec {
        name: "scale-out",
        aliases: &[],
        runs_on: CloudOperationRunsOn::Agent,
        summary: "raises a service's or group's desired count, within its limits: an ECS service's desired count, an Auto Scaling group's desired capacity, an App Service plan's or VM scale set's instance count, a Cloud Run service's minimum instances, a managed instance group's size or the instances of an App Engine service's manually scaled version",
        takes_resource: true,
        kinds: &[
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "ecs-service", tier: SAFE, requires_human: false, api_call: "ecs:UpdateService with desiredCount", permissions: &["ecs:UpdateService", "ecs:DescribeServices", "application-autoscaling:DescribeScalableTargets"] },
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "autoscaling-group", tier: SAFE, requires_human: false, api_call: "autoscaling:SetDesiredCapacity", permissions: &["autoscaling:SetDesiredCapacity", "autoscaling:DescribeAutoScalingGroups"] },
            CloudOperationKindSpec { provider: CloudProvider::Azure, kind: "app-service-plan", tier: SAFE, requires_human: false, api_call: "Microsoft.Web/serverfarms update of sku.capacity", permissions: &["Microsoft.Web/serverfarms/write", "Microsoft.Web/serverfarms/read"] },
            CloudOperationKindSpec { provider: CloudProvider::Azure, kind: "vm-scale-set", tier: SAFE, requires_human: false, api_call: "Microsoft.Compute/virtualMachineScaleSets update of sku.capacity", permissions: &["Microsoft.Compute/virtualMachineScaleSets/write", "Microsoft.Compute/virtualMachineScaleSets/read"] },
            CloudOperationKindSpec { provider: CloudProvider::Gcp, kind: "cloud-run-service", tier: SAFE, requires_human: false, api_call: "run.services.patch of scaling.minInstanceCount", permissions: &["run.services.update", "run.services.get"] },
            CloudOperationKindSpec { provider: CloudProvider::Gcp, kind: "managed-instance-group", tier: SAFE, requires_human: false, api_call: "compute.instanceGroupManagers.resize", permissions: &["compute.instanceGroupManagers.update", "compute.instanceGroupManagers.get"] },
            CloudOperationKindSpec { provider: CloudProvider::Gcp, kind: "app-engine-service", tier: SAFE, requires_human: false, api_call: "appengine.apps.services.versions.patch of manualScaling.instances (the version that serves all its traffic)", permissions: &["appengine.versions.update", "appengine.versions.get", "appengine.services.get"] },
        ],
        flags: &[CloudParamSpec { name: "count", kind: CloudParamKind::Integer, value_label: "N", description: "the new desired count, above the current one and within the group's maximum (at most double the current count where the platform sets no maximum; 1-1000)", minimum: Some(1), maximum: Some(1000), default_value: None, required: true, kinds: None }],
        undo: Some(CloudUndoSpec { operation: "scale-in", value_flag: Some("count"), value_key: Some("count"), keep_flags: &[] }),
        undo_note: "",
    },
    CloudOperationSpec {
        name: "scale-in",
        aliases: &[],
        runs_on: CloudOperationRunsOn::Agent,
        summary: "lowers a service's or group's desired count, never below its minimum or to zero",
        takes_resource: true,
        kinds: &[
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "ecs-service", tier: RISKY, requires_human: false, api_call: "ecs:UpdateService with desiredCount", permissions: &["ecs:UpdateService", "ecs:DescribeServices", "application-autoscaling:DescribeScalableTargets"] },
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "autoscaling-group", tier: RISKY, requires_human: false, api_call: "autoscaling:SetDesiredCapacity", permissions: &["autoscaling:SetDesiredCapacity", "autoscaling:DescribeAutoScalingGroups"] },
            CloudOperationKindSpec { provider: CloudProvider::Azure, kind: "app-service-plan", tier: RISKY, requires_human: false, api_call: "Microsoft.Web/serverfarms update of sku.capacity", permissions: &["Microsoft.Web/serverfarms/write", "Microsoft.Web/serverfarms/read"] },
            CloudOperationKindSpec { provider: CloudProvider::Azure, kind: "vm-scale-set", tier: RISKY, requires_human: false, api_call: "Microsoft.Compute/virtualMachineScaleSets update of sku.capacity", permissions: &["Microsoft.Compute/virtualMachineScaleSets/write", "Microsoft.Compute/virtualMachineScaleSets/read"] },
            CloudOperationKindSpec { provider: CloudProvider::Gcp, kind: "cloud-run-service", tier: RISKY, requires_human: false, api_call: "run.services.patch of scaling.minInstanceCount", permissions: &["run.services.update", "run.services.get"] },
            CloudOperationKindSpec { provider: CloudProvider::Gcp, kind: "managed-instance-group", tier: RISKY, requires_human: false, api_call: "compute.instanceGroupManagers.resize", permissions: &["compute.instanceGroupManagers.update", "compute.instanceGroupManagers.get"] },
            CloudOperationKindSpec { provider: CloudProvider::Gcp, kind: "app-engine-service", tier: RISKY, requires_human: false, api_call: "appengine.apps.services.versions.patch of manualScaling.instances (the version that serves all its traffic)", permissions: &["appengine.versions.update", "appengine.versions.get", "appengine.services.get"] },
        ],
        flags: &[CloudParamSpec { name: "count", kind: CloudParamKind::Integer, value_label: "N", description: "the new desired count, below the current one and not below the group's minimum (1-1000; never 0)", minimum: Some(1), maximum: Some(1000), default_value: None, required: true, kinds: None }],
        undo: Some(CloudUndoSpec { operation: "scale-out", value_flag: Some("count"), value_key: Some("count"), keep_flags: &[] }),
        undo_note: "",
    },
    CloudOperationSpec {
        name: "reboot-instance",
        aliases: &[],
        runs_on: CloudOperationRunsOn::Agent,
        summary: "reboots an instance, a virtual machine or a database server in place (an RDS instance without failover)",
        takes_resource: true,
        kinds: &[
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "ec2-instance", tier: RISKY, requires_human: false, api_call: "ec2:RebootInstances", permissions: &["ec2:RebootInstances", "ec2:DescribeInstances"] },
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "rds-instance", tier: RISKY, requires_human: false, api_call: "rds:RebootDBInstance without ForceFailover", permissions: &["rds:RebootDBInstance", "rds:DescribeDBInstances"] },
            CloudOperationKindSpec { provider: CloudProvider::Azure, kind: "virtual-machine", tier: RISKY, requires_human: false, api_call: "Microsoft.Compute/virtualMachines restart", permissions: &["Microsoft.Compute/virtualMachines/restart/action", "Microsoft.Compute/virtualMachines/read"] },
            CloudOperationKindSpec { provider: CloudProvider::Azure, kind: "postgresql-flexible-server", tier: RISKY, requires_human: false, api_call: "Microsoft.DBforPostgreSQL/flexibleServers restart", permissions: &["Microsoft.DBforPostgreSQL/flexibleServers/restart/action", "Microsoft.DBforPostgreSQL/flexibleServers/read"] },
            CloudOperationKindSpec { provider: CloudProvider::Azure, kind: "mysql-flexible-server", tier: RISKY, requires_human: false, api_call: "Microsoft.DBforMySQL/flexibleServers restart", permissions: &["Microsoft.DBforMySQL/flexibleServers/restart/action", "Microsoft.DBforMySQL/flexibleServers/read"] },
            CloudOperationKindSpec { provider: CloudProvider::Gcp, kind: "compute-instance", tier: RISKY, requires_human: false, api_call: "compute.instances.reset", permissions: &["compute.instances.reset", "compute.instances.get"] },
            CloudOperationKindSpec { provider: CloudProvider::Gcp, kind: "cloud-sql-instance", tier: RISKY, requires_human: false, api_call: "Cloud SQL instances.restart", permissions: &["cloudsql.instances.restart", "cloudsql.instances.get"] },
        ],
        flags: &[],
        undo: None,
        undo_note: "nothing to undo",
    },
    CloudOperationSpec {
        name: "roll-back-service",
        aliases: &["rollback-service"],
        runs_on: CloudOperationRunsOn::Agent,
        summary: "moves a service back to the version it ran before (or to --to): an ECS service's previous task definition, a Lambda alias's previous version, an App Service slot swap back, a Container App's or Cloud Run service's traffic to its previous revision, or an App Engine service's traffic to its previous version",
        takes_resource: true,
        kinds: &[
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "ecs-service", tier: RISKY, requires_human: false, api_call: "ecs:UpdateService with taskDefinition (a revision of the service's own family)", permissions: &["ecs:UpdateService", "ecs:DescribeServices", "ecs:ListTaskDefinitions"] },
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "lambda-alias", tier: RISKY, requires_human: false, api_call: "lambda:UpdateAlias with FunctionVersion (a version of the same function)", permissions: &["lambda:UpdateAlias", "lambda:GetAlias", "lambda:ListVersionsByFunction"] },
            CloudOperationKindSpec { provider: CloudProvider::Azure, kind: "app-service", tier: RISKY, requires_human: false, api_call: "Microsoft.Web/sites slotsswap between --slot and production", permissions: &["Microsoft.Web/sites/slotsswap/action", "Microsoft.Web/sites/slots/read"] },
            CloudOperationKindSpec { provider: CloudProvider::Azure, kind: "container-app", tier: RISKY, requires_human: false, api_call: "Microsoft.App/containerApps update of its traffic weights (a revision of the same app)", permissions: &["Microsoft.App/containerApps/write", "Microsoft.App/containerApps/read", "Microsoft.App/containerApps/revisions/read"] },
            CloudOperationKindSpec { provider: CloudProvider::Gcp, kind: "cloud-run-service", tier: RISKY, requires_human: false, api_call: "run.services.patch of its traffic (a revision of the same service)", permissions: &["run.services.update", "run.services.get", "run.revisions.list"] },
            CloudOperationKindSpec { provider: CloudProvider::Gcp, kind: "app-engine-service", tier: RISKY, requires_human: false, api_call: "appengine.apps.services.patch of its traffic split (a version of the same service)", permissions: &["appengine.services.update", "appengine.services.get", "appengine.versions.list"] },
        ],
        flags: &[CloudParamSpec { name: "to", kind: CloudParamKind::Version, value_label: "VERSION", description: "the version to move to (a task definition family:revision, a Lambda version, a revision or App Engine version name); without it, the one before the current one", minimum: None, maximum: None, default_value: None, required: false, kinds: Some(&["ecs-service", "lambda-alias", "container-app", "cloud-run-service", "app-engine-service"]) }, CloudParamSpec { name: "slot", kind: CloudParamKind::SlotName, value_label: "SLOT", description: "the deployment slot to swap with production (swapping the same pair again puts each version back)", minimum: None, maximum: None, default_value: None, required: true, kinds: Some(&["app-service"]) }],
        undo: Some(CloudUndoSpec { operation: "roll-back-service", value_flag: Some("to"), value_key: Some("version"), keep_flags: &["slot"] }),
        undo_note: "",
    },
    CloudOperationSpec {
        name: "set-concurrency",
        aliases: &[],
        runs_on: CloudOperationRunsOn::Agent,
        summary: "sets how many copies may run at once: a Lambda function's reserved concurrency or a Cloud Run service's maximum instances",
        takes_resource: true,
        kinds: &[
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "lambda-function", tier: RISKY, requires_human: false, api_call: "lambda:PutFunctionConcurrency (DeleteFunctionConcurrency for none)", permissions: &["lambda:PutFunctionConcurrency", "lambda:DeleteFunctionConcurrency", "lambda:GetFunctionConcurrency"] },
            CloudOperationKindSpec { provider: CloudProvider::Gcp, kind: "cloud-run-service", tier: RISKY, requires_human: false, api_call: "run.services.patch of the template's scaling.maxInstanceCount", permissions: &["run.services.update", "run.services.get"] },
        ],
        flags: &[CloudParamSpec { name: "value", kind: CloudParamKind::Limit, value_label: "N|none", description: "the new limit (1-10000; never 0, which would stop it), or none for no explicit limit", minimum: Some(1), maximum: Some(10000), default_value: None, required: true, kinds: None }],
        undo: Some(CloudUndoSpec { operation: "set-concurrency", value_flag: Some("value"), value_key: Some("value"), keep_flags: &[] }),
        undo_note: "",
    },
    CloudOperationSpec {
        name: "fail-over-database",
        aliases: &["failover-database"],
        runs_on: CloudOperationRunsOn::Agent,
        summary: "fails a database over to its standby: an Aurora cluster failover, an RDS Multi-AZ reboot with failover, a SQL failover group failover or a Cloud SQL failover",
        takes_resource: true,
        kinds: &[
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "rds-cluster", tier: RISKY, requires_human: true, api_call: "rds:FailoverDBCluster", permissions: &["rds:FailoverDBCluster", "rds:DescribeDBClusters"] },
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "rds-instance", tier: RISKY, requires_human: true, api_call: "rds:RebootDBInstance with ForceFailover (Multi-AZ only)", permissions: &["rds:RebootDBInstance", "rds:DescribeDBInstances"] },
            CloudOperationKindSpec { provider: CloudProvider::Azure, kind: "sql-failover-group", tier: RISKY, requires_human: true, api_call: "Microsoft.Sql/servers/failoverGroups failover (planned)", permissions: &["Microsoft.Sql/servers/failoverGroups/failover/action", "Microsoft.Sql/servers/failoverGroups/read"] },
            CloudOperationKindSpec { provider: CloudProvider::Gcp, kind: "cloud-sql-instance", tier: RISKY, requires_human: true, api_call: "Cloud SQL instances.failover (high availability only)", permissions: &["cloudsql.instances.failover", "cloudsql.instances.get"] },
        ],
        flags: &[],
        undo: Some(CloudUndoSpec { operation: "fail-over-database", value_flag: None, value_key: None, keep_flags: &[] }),
        undo_note: "",
    },
    CloudOperationSpec {
        name: "stop-instance",
        aliases: &[],
        runs_on: CloudOperationRunsOn::Agent,
        summary: "stops an instance, virtual machine or container group (an Azure VM is deallocated)",
        takes_resource: true,
        kinds: &[
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "ec2-instance", tier: RISKY, requires_human: true, api_call: "ec2:StopInstances", permissions: &["ec2:StopInstances", "ec2:DescribeInstances"] },
            CloudOperationKindSpec { provider: CloudProvider::Azure, kind: "virtual-machine", tier: RISKY, requires_human: true, api_call: "Microsoft.Compute/virtualMachines deallocate", permissions: &["Microsoft.Compute/virtualMachines/deallocate/action", "Microsoft.Compute/virtualMachines/read"] },
            CloudOperationKindSpec { provider: CloudProvider::Azure, kind: "container-group", tier: RISKY, requires_human: true, api_call: "Microsoft.ContainerInstance/containerGroups stop", permissions: &["Microsoft.ContainerInstance/containerGroups/stop/action", "Microsoft.ContainerInstance/containerGroups/read"] },
            CloudOperationKindSpec { provider: CloudProvider::Gcp, kind: "compute-instance", tier: RISKY, requires_human: true, api_call: "compute.instances.stop", permissions: &["compute.instances.stop", "compute.instances.get"] },
        ],
        flags: &[],
        undo: Some(CloudUndoSpec { operation: "start-instance", value_flag: None, value_key: None, keep_flags: &[] }),
        undo_note: "",
    },
    CloudOperationSpec {
        name: "redrive-queue",
        aliases: &[],
        runs_on: CloudOperationRunsOn::Agent,
        summary: "moves the messages of an SQS dead-letter queue back to the queue they came from",
        takes_resource: true,
        kinds: &[
            CloudOperationKindSpec { provider: CloudProvider::Aws, kind: "sqs-queue", tier: RISKY, requires_human: true, api_call: "sqs:StartMessageMoveTask from the dead-letter queue to its source queue", permissions: &["sqs:StartMessageMoveTask", "sqs:GetQueueAttributes", "sqs:ListDeadLetterSourceQueues", "sqs:ReceiveMessage", "sqs:DeleteMessage", "sqs:SendMessage"] },
        ],
        flags: &[],
        undo: None,
        undo_note: "nothing to undo",
    },
];

const NEVER_OPERATIONS: &[(&[&str], &str)] = &[
    (&["delete", "terminate", "remove", "destroy", "rm", "purge", "purge-queue", "delete-service", "terminate-instance", "delete-instance"], "deleting, terminating or purging anything is never available"),
    (&["iam", "attach-role-policy", "put-role-policy", "create-access-key", "create-role", "role-assignment", "add-iam-policy-binding", "set-iam-policy"], "IAM roles, policies, users and keys are never changed"),
    (&["authorize-security-group-ingress", "security-group", "firewall", "nsg", "route-table", "open-port"], "security groups, network security groups, firewall rules and route tables are never changed"),
    (&["get-secret-value", "secret", "secrets", "kms", "decrypt", "get-parameter"], "secrets and keys are never read or changed"),
    (&["s3", "get-object", "put-object", "query", "scan", "sql", "exec", "run-command", "ssm", "ssh"], "storage and database contents are never read or written, and nothing runs inside a resource"),
    (&["resize-instance", "modify-instance", "change-instance-type", "snapshot", "create-snapshot", "restore", "restore-db-instance", "set-min", "set-max", "update-auto-scaling-group"], "instance types, snapshots and restores, and a group's minimum or maximum are never changed"),
    (&["update-environment", "rebuild-environment", "swap-environment-cnames", "pause-service", "resume-service"], "deploying a version to an Elastic Beanstalk environment, rebuilding one or swapping its URL, and pausing an App Runner service are left to a person"),
];

const ALIASES_OF_CHANGES: &[(&str, &str)] = &[
    ("restart", "restart-service"),
    ("force-new-deployment", "restart-service"),
    ("redeploy", "restart-service"),
    ("start-deployment", "restart-service"),
    ("restart-app-server", "restart-service"),
    ("migrate-traffic", "roll-back-service"),
    ("start", "start-instance"),
    ("start-instances", "start-instance"),
    ("start-vm", "start-instance"),
    ("stop", "stop-instance"),
    ("stop-instances", "stop-instance"),
    ("deallocate", "stop-instance"),
    ("reboot", "reboot-instance"),
    ("reboot-instances", "reboot-instance"),
    ("reset", "reboot-instance"),
    ("scale", "scale-out or scale-in"),
    ("set-desired-capacity", "scale-out or scale-in"),
    (
        "update-service",
        "restart-service, scale-out, scale-in or roll-back-service",
    ),
    ("rollback", "roll-back-service"),
    ("roll-back", "roll-back-service"),
    ("failover", "fail-over-database"),
    ("put-function-concurrency", "set-concurrency"),
    ("redrive", "redrive-queue"),
    ("start-message-move-task", "redrive-queue"),
    ("get", "describe"),
    ("show", "describe"),
    ("status", "describe"),
    ("health", "target-health"),
    ("describe-target-health", "target-health"),
    ("quota", "quota-usage"),
    ("log", "read-logs"),
    ("tail", "read-logs"),
    ("who-am-i", "whoami"),
    ("get-caller-identity", "whoami"),
];
