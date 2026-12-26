//! Cloud resource ID parsers and formatters for AWS ARNs, Azure resource IDs,
//! and Google Cloud full resource names.

use std::collections::BTreeMap;

use super::CloudProvider;
use crate::core::utf16_len;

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
pub(super) fn made_of(
    text: &str,
    least: usize,
    most: usize,
    allowed: impl Fn(char) -> bool,
) -> bool {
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

pub(super) fn is_lower_alnum(c: char) -> bool {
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

pub(super) fn is_digits(text: &str, least: usize, most: usize) -> bool {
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
    is_cloud_account_id(CloudProvider::Gcp, text) || is_digits(text, 1, 20)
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

/// Whether `id` is written as `provider` writes the id of an account: the 12 digits of an AWS
/// account, an Azure subscription's GUID in lower case, a Google Cloud project's id
/// (`CLOUD_ACCOUNT_ID_PATTERNS`).
pub fn is_cloud_account_id(provider: CloudProvider, id: &str) -> bool {
    match provider {
        CloudProvider::Aws => is_digits(id, 12, 12),
        CloudProvider::Azure => is_uuid_of(id, is_lower_hex),
        CloudProvider::Gcp => is_bounded_name(
            id,
            6,
            30,
            |c| c.is_ascii_lowercase(),
            |c| is_lower_alnum(c) || c == '-',
            is_lower_alnum,
        ),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_account_id_is_written_as_its_cloud_writes_it() {
        const SUBSCRIPTION: &str = "3f1c9a52-7b0e-4c1d-9a65-0d2f8e7b4c11";
        for (id, of) in [
            ("123456789012", Some(CloudProvider::Aws)),
            (SUBSCRIPTION, Some(CloudProvider::Azure)),
            ("shop-prod-1", Some(CloudProvider::Gcp)),
            ("", None),
            ("12345678901", None),
            ("1234567890123", None),
            ("3F1C9A52-7B0E-4C1D-9A65-0D2F8E7B4C11", None),
            ("ip-10-0-0-1.eu-west-1.compute.internal", None),
            ("Shop-prod-1", None),
            ("shop-prod-", None),
            ("shop", None),
        ] {
            for provider in CloudProvider::ALL {
                let is_one = is_cloud_account_id(provider, id);
                assert_eq!(is_one, of == Some(provider), "{id} of {}", provider.name());
            }
        }
    }

    #[test]
    fn cloud_resource_id_helpers_cover_parts_quoting_and_provider_comparison() -> Result<(), String>
    {
        assert!(is_same_cloud_resource_id(
            CloudProvider::Azure,
            "/Subscriptions/ABC/resourceGroups/RG",
            "/subscriptions/abc/resourcegroups/rg"
        ));
        assert!(!is_same_cloud_resource_id(
            CloudProvider::Aws,
            "arn:aws:ecs:us-east-1:123456789012:service/Prod/Web",
            "arn:aws:ecs:us-east-1:123456789012:service/prod/web"
        ));
        assert!(is_same_cloud_resource_id(
            CloudProvider::Gcp,
            "projects/p/zones/z/instances/i",
            "projects/p/zones/z/instances/i"
        ));

        let id = parse_cloud_resource_id(
            CloudProvider::Aws,
            "arn:aws:ecs:us-east-1:123456789012:service/prod/web",
        )?;
        assert_eq!(id.part("cluster"), "prod");
        assert_eq!(id.part("missing"), "");
        // Control characters in invalid IDs exercise json_quote escape branches.
        let err = parse_cloud_resource_id(CloudProvider::Aws, "bad\u{8}\u{c}\n\r\"\\");
        assert!(err.is_err());
        Ok(())
    }
}
