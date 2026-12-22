//! The closed catalog of what OneUptime AI may run on an AWS account, an Azure subscription or
//! a Google Cloud project (`CloudOperationCatalog`), and the grammar that reads a command into
//! exactly one of its operations (`parseCloudCommand`, `CloudCommandPolicy`):
//!
//! ```text
//! cloud <operation> [resource] [--flag value | --flag=value]...
//! ```
//!
//! The resource is its cloud's own id of one resource: an ARN, an Azure resource ID or a Google
//! Cloud full resource name. Nothing else is a command: there are no free-form `aws`, `az` or
//! `gcloud` calls, and each refusal says what there is.
//!
//! The catalog itself - the operations, the kinds of resource each takes, its flags and its
//! tiers - is `cloud_catalog.json`, written from the TypeScript one the Dashboard reads by
//! `Scripts/RustCodegen/GenerateCloudOperationCatalog.js`, which also writes the entries a test
//! holds this grammar to.

use super::allowlist::{MAX_COMMAND_LENGTH, WILDCARD};
use super::AiResourceType;
use crate::js;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::LazyLock;

/// The program every cloud command starts with. It is no real program: an agent maps each
/// operation to the one API call it owns.
pub const CLOUD_PROGRAM: &str = "cloud";

/// The operation that checks one change the way an agent would make it, without making it.
const DRY_RUN: &str = "dry-run";

/// How long a resource's id is at most.
const MAX_RESOURCE_ID_LENGTH: usize = 1600;

/// How long a word is quoted back at most.
const MAX_QUOTED_WORD_LENGTH: usize = 64;

/// How many combinations of stand-ins an entry is tried with at most.
const MAX_WILDCARD_COMBINATIONS: usize = 4096;

/// What a `*` is tried as for any kind of resource: two names and four numbers.
const GENERIC_STAND_INS: [&str; 6] = ["placeholder-1", "placeholder-2", "1000", "1001", "1", "2"];

/// The flags a person may write out of a cloud's own command line, which name what a resource's
/// id already says or whose credentials to use.
const FLAGS_OF_OTHER_TOOLS: [&str; 8] = [
    "region",
    "profile",
    "role-arn",
    "subscription",
    "project",
    "account",
    "credentials",
    "endpoint-url",
];

/// A cloud.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    /// Amazon Web Services.
    Aws,
    /// Microsoft Azure.
    Azure,
    /// Google Cloud.
    Gcp,
}

impl Provider {
    /// The cloud a kind of resource's agent acts in, if it is a cloud account.
    pub const fn of(kind: AiResourceType) -> Option<Self> {
        match kind {
            AiResourceType::AwsAccount => Some(Self::Aws),
            AiResourceType::AzureSubscription => Some(Self::Azure),
            AiResourceType::GoogleCloudProject => Some(Self::Gcp),
            _ => None,
        }
    }

    /// The cloud's name.
    const fn name(self) -> &'static str {
        match self {
            Self::Aws => "AWS",
            Self::Azure => "Azure",
            Self::Gcp => "Google Cloud",
        }
    }

    /// What the cloud calls a resource's id.
    const fn id_name(self) -> &'static str {
        match self {
            Self::Aws => "ARN",
            Self::Azure => "Azure resource ID",
            Self::Gcp => "Google Cloud full resource name",
        }
    }
}

/// How much a command changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum Tier {
    /// Nothing: it only reads.
    Read,
    /// Something that is put back by itself or is easily put back.
    SafeWrite,
    /// Something a person approves.
    RiskyWrite,
    /// Nothing the catalog has: it never runs.
    Denied,
}

/// The catalog, as the generator writes it.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Catalog {
    kinds: Vec<ResourceKind>,
    operations: Vec<Operation>,
    never_operations: Vec<NeverOperations>,
    aliases_of_changes: BTreeMap<String, String>,
    stand_ins: StandIns,
}

/// A kind of resource the operations know.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResourceKind {
    provider: Provider,
    kind: String,
    display_name: String,
}

/// An operation.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Operation {
    name: String,
    aliases: Vec<String>,
    summary: String,
    takes_resource: bool,
    kinds: Vec<OperationKind>,
    flags: Vec<Flag>,
}

/// How an operation applies to one kind of resource; `*` is any resource of the cloud.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OperationKind {
    provider: Provider,
    kind: String,
    tier: Tier,
    requires_human: bool,
    api_call: String,
}

/// A flag of an operation.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Flag {
    name: String,
    kind: FlagKind,
    value_label: String,
    description: String,
    minimum: Option<u64>,
    maximum: Option<u64>,
    required: bool,
    kinds: Option<Vec<String>>,
}

/// How a flag's value is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
enum FlagKind {
    Integer,
    Limit,
    Version,
    SlotName,
    SearchText,
}

/// Words that name something no operation does, and why none does.
#[derive(Debug, Deserialize)]
struct NeverOperations {
    words: Vec<String>,
    reason: String,
}

/// The ids a `*` is tried as in each cloud.
#[derive(Debug, Default, Deserialize)]
struct StandIns {
    aws: Vec<String>,
    azure: Vec<String>,
    gcp: Vec<String>,
}

static CATALOG: LazyLock<Catalog> = LazyLock::new(|| {
    // A test reads every entry of it: one that cannot be read fails there, not here.
    serde_json::from_str(include_str!("cloud_catalog.json")).unwrap_or_default()
});

impl Catalog {
    /// The operation `word` names exactly, by its name or an alias.
    fn operation(&self, word: &str) -> Option<&Operation> {
        self.operations.iter().find(|operation| {
            operation.name == word || operation.aliases.iter().any(|alias| alias == word)
        })
    }

    /// The kind of resource `kind` of `provider`.
    fn kind(&self, provider: Provider, kind: Option<&str>) -> Option<&ResourceKind> {
        let kind = kind?;
        self.kinds
            .iter()
            .find(|known| known.provider == provider && known.kind == kind)
    }

    fn stand_ins(&self, provider: Provider) -> &[String] {
        match provider {
            Provider::Aws => &self.stand_ins.aws,
            Provider::Azure => &self.stand_ins.azure,
            Provider::Gcp => &self.stand_ins.gcp,
        }
    }

    /// "the operations on AWS are describe, ...".
    fn operation_list(&self, provider: Provider) -> String {
        let names: Vec<&str> = self
            .operations
            .iter()
            .filter(|operation| operation.is_available(provider))
            .map(|operation| operation.name.as_str())
            .collect();
        format!(
            "the operations on {} are {}",
            provider.name(),
            names.join(", ")
        )
    }

    /// What somebody who wrote `word` for an operation is told.
    fn unknown_operation(&self, word: &str, provider: Provider) -> String {
        let folded = word.to_lowercase();
        if self.operation(&folded).is_some() {
            return format!(
                "operations are lowercase: write {}, not {}",
                quoted(&folded),
                quoted(word)
            );
        }
        let operations = self.operation_list(provider);
        if matches!(word, "aws" | "az" | "gcloud") {
            return format!(
                "cloud is not the {word} CLI and never runs one: it runs one operation from a fixed catalog; {operations}"
            );
        }
        if let Some(never) = self
            .never_operations
            .iter()
            .find(|never| never.words.contains(&folded))
        {
            return format!(
                "{} is not available: {}; {operations}",
                quoted(word),
                never.reason
            );
        }
        if let Some(instead) = self.aliases_of_changes.get(&folded) {
            return format!(
                "{} is not a cloud operation; write {instead} instead",
                quoted(word)
            );
        }
        format!("{} is not a cloud operation; {operations}", quoted(word))
    }
}

impl Operation {
    fn is_available(&self, provider: Provider) -> bool {
        self.kinds.iter().any(|kind| kind.provider == provider)
    }

    /// Whether it changes anything, on some kind of resource.
    fn is_change(&self) -> bool {
        self.kinds.iter().any(|kind| kind.tier != Tier::Read)
    }

    /// How it applies to `kind` of `provider`: the kind's own entry, else any resource's.
    fn for_kind(&self, provider: Provider, kind: Option<&str>) -> Option<&OperationKind> {
        let of_cloud = || self.kinds.iter().filter(|spec| spec.provider == provider);
        of_cloud()
            .find(|spec| Some(spec.kind.as_str()) == kind)
            .or_else(|| of_cloud().rfind(|spec| spec.kind == "*"))
    }

    /// The kinds of `provider` it names, as sentences name them.
    fn kind_names<'a>(&'a self, catalog: &'a Catalog, provider: Provider) -> Vec<&'a str> {
        self.kinds
            .iter()
            .filter(|spec| spec.provider == provider && spec.kind != "*")
            .map(|spec| {
                catalog
                    .kind(provider, Some(&spec.kind))
                    .map_or(spec.kind.as_str(), |known| known.display_name.as_str())
            })
            .collect()
    }

    /// "cloud scale-out RESOURCE --count N", for `kind` when it is known.
    fn usage(&self, kind: Option<&str>) -> String {
        let mut words = vec![CLOUD_PROGRAM.to_string(), self.name.clone()];
        if self.takes_resource {
            words.push("RESOURCE".to_string());
        }
        for flag in &self.flags {
            if kind.is_some() && !flag.applies_to(kind) {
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

    /// "cloud scale-out takes --count".
    fn flag_list(&self) -> String {
        if self.flags.is_empty() {
            return format!("cloud {} takes no flags", self.name);
        }
        let names: Vec<String> = self
            .flags
            .iter()
            .map(|flag| format!("--{}", flag.name))
            .collect();
        format!("cloud {} takes {}", self.name, joined(&names))
    }
}

impl Flag {
    /// Whether it applies to a resource of `kind`.
    fn applies_to(&self, kind: Option<&str>) -> bool {
        self.kinds.as_ref().is_none_or(|kinds| {
            kind.is_some_and(|kind| kinds.iter().any(|applies| applies == kind))
        })
    }

    /// Why `value` is none of its, if it is not.
    fn value_problem(&self, value: &str) -> Option<String> {
        let got = || quoted(value);
        let name = &self.name;
        match self.kind {
            FlagKind::Integer | FlagKind::Limit => {
                let is_limit = self.kind == FlagKind::Limit;
                if is_limit && value == "none" {
                    return None;
                }
                let minimum = self.minimum.unwrap_or(0);
                let maximum = self.maximum.unwrap_or(1000);
                if whole_number(value).is_some_and(|n| (minimum..=maximum).contains(&n)) {
                    return None;
                }
                Some(format!(
                    "--{name} must be a whole number from {minimum} to {maximum}{}, written without leading zeros (got {})",
                    if is_limit {
                        " or the word \"none\""
                    } else {
                        ""
                    },
                    got()
                ))
            }
            FlagKind::Version => {
                let is_one = made_of(value, 1, 255, |c| {
                    c.is_ascii_alphanumeric() || "._:$-".contains(c)
                }) && !value.starts_with('-');
                (!is_one).then(|| {
                    format!(
                        "--{name} must be one version or revision name of 1-255 letters, digits and . _ : $ - that does not start with \"-\" (got {})",
                        got()
                    )
                })
            }
            FlagKind::SlotName => {
                let is_one = made_of(value, 1, 59, |c| c.is_ascii_alphanumeric() || c == '-')
                    && !value.starts_with('-');
                (!is_one).then(|| {
                    format!(
                        "--{name} must be a deployment slot's name: letters, digits and - (got {})",
                        got()
                    )
                })
            }
            FlagKind::SearchText => {
                let is_one = made_of(value, 1, 128, |c| {
                    c.is_ascii_alphanumeric() || " _.:/@=,+#()-".contains(c)
                }) && !js::trim(value).is_empty();
                (!is_one).then(|| {
                    format!(
                        "--{name} must be 1-128 letters, digits, spaces and . _ : / @ = , + # ( ) - \u{2014} no quotes, backslashes or query syntax (got {})",
                        got()
                    )
                })
            }
        }
    }
}

/// A whole number written without leading zeros, of nine digits at most.
fn whole_number(text: &str) -> Option<u64> {
    let is_one =
        made_of(text, 1, 9, |c| c.is_ascii_digit()) && (text == "0" || !text.starts_with('0'));
    is_one.then(|| text.parse().ok()).flatten()
}

/// Whether `text` is `least` to `most` characters, each of them `allowed`.
fn made_of(text: &str, least: usize, most: usize, allowed: impl Fn(char) -> bool) -> bool {
    let length = text.chars().count();
    (least..=most).contains(&length) && text.chars().all(allowed)
}

/// "a", "a and b", "a, b and c".
fn joined<T: AsRef<str>>(words: &[T]) -> String {
    let words: Vec<&str> = words.iter().map(AsRef::as_ref).collect();
    match words.split_last() {
        None => String::new(),
        Some((last, [])) => (*last).to_string(),
        Some((last, others)) => format!("{} and {last}", others.join(", ")),
    }
}

/// A word as a refusal quotes it: as JSON writes it, and cut when it is long.
fn quoted(word: &str) -> String {
    let shown = if js::length(word) > MAX_QUOTED_WORD_LENGTH {
        format!("{}...", js::slice(word, MAX_QUOTED_WORD_LENGTH))
    } else {
        word.to_string()
    };
    serde_json::Value::String(shown).to_string()
}

/// "an ECS service", "a container group".
fn with_article(name: &str) -> String {
    let is_initialism_read_with_a_vowel = ["RDS", "SQS"].iter().any(|initialism| {
        name.strip_prefix(initialism)
            .is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
    });
    let takes_an =
        is_initialism_read_with_a_vowel || name.starts_with(|c: char| "AEIOUaeiou".contains(c));
    format!("{} {name}", if takes_an { "an" } else { "a" })
}

/// One resource's id, read: the id a command carries, and its kind when the catalog knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Resource {
    kind: Option<&'static str>,
}

/// Reads one resource's id in `provider`, or says why it is not one.
fn read_resource_id(provider: Provider, id: &str) -> Result<Resource, String> {
    if id.is_empty() {
        return Err(format!("name the resource by its {}", provider.id_name()));
    }
    let length = js::length(id);
    if length > MAX_RESOURCE_ID_LENGTH {
        return Err(format!(
            "the {} is {length} characters long; the most cloud reads is {MAX_RESOURCE_ID_LENGTH}",
            provider.id_name()
        ));
    }
    let (kind, example) = match provider {
        Provider::Aws => (
            read_arn(id),
            "an AWS resource is named by its ARN, such as arn:aws:ecs:us-east-1:123456789012:service/prod/web",
        ),
        Provider::Azure => (
            read_azure_id(id),
            "an Azure resource is named by its resource ID, such as /subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/prod/providers/Microsoft.Web/sites/web",
        ),
        Provider::Gcp => (
            read_full_resource_name(id),
            "a Google Cloud resource is named by its full resource name, such as //run.googleapis.com/projects/my-project/locations/us-central1/services/web",
        ),
    };
    kind.map(|kind| Resource { kind })
        .ok_or_else(|| format!("{example} (got {})", quoted(id)))
}

/// Whether `text` is lowercase hexadecimal of `length` digits.
fn is_hex(text: &str, length: usize) -> bool {
    made_of(text, length, length, |c| {
        c.is_ascii_digit() || ('a'..='f').contains(&c)
    })
}

/// Whether `text` is a UUID, in lowercase unless `any_case`.
fn is_uuid(text: &str, any_case: bool) -> bool {
    let folded = if any_case {
        text.to_ascii_lowercase()
    } else {
        text.to_string()
    };
    let parts: Vec<&str> = folded.split('-').collect();
    let lengths = [8, 4, 4, 4, 12];
    parts.len() == lengths.len()
        && parts
            .iter()
            .zip(lengths)
            .all(|(part, length)| is_hex(part, length))
}

/// Letters, digits, `_` and `-`.
fn is_name_character(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// An AWS Region as an ARN writes it ("us-east-1", "us-gov-west-1", "us-isob-east-1").
fn is_aws_region(text: &str) -> bool {
    let mut parts: Vec<&str> = text.split('-').collect();
    if parts.len() == 4 && ["gov", "iso", "isob"].contains(&parts[1]) {
        parts.remove(1);
    }
    let [area, direction, number] = parts.as_slice() else {
        return false;
    };
    made_of(area, 2, 2, |c| c.is_ascii_lowercase())
        && made_of(direction, 2, 12, |c| c.is_ascii_lowercase())
        && made_of(number, 1, 2, |c| c.is_ascii_digit())
}

/// `arn:partition:service:region:account:resource`: the kind of resource it names, or `None`
/// when it is no ARN.
fn read_arn(id: &str) -> Option<Option<&'static str>> {
    let mut fields = id.splitn(6, ':');
    let (arn, partition, service, region, account, resource) = (
        fields.next()?,
        fields.next()?,
        fields.next()?,
        fields.next()?,
        fields.next()?,
        fields.next()?,
    );
    let is_arn = arn == "arn"
        && ["aws", "aws-cn", "aws-us-gov", "aws-iso", "aws-iso-b"].contains(&partition)
        && made_of(service, 1, 63, |c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'
        })
        && !service.starts_with('-')
        && (region.is_empty() || is_aws_region(region))
        && (account.is_empty() || made_of(account, 12, 12, |c| c.is_ascii_digit()))
        && made_of(resource, 1, 1500, |c| {
            c.is_ascii_alphanumeric() || "_.:/@+=,$#-".contains(c)
        });
    if !is_arn {
        return None;
    }
    let by_slash: Vec<&str> = resource.split('/').collect();
    let by_colon: Vec<&str> = resource.split(':').collect();
    let kind = match service {
        "ecs" => match by_slash.as_slice() {
            ["service", cluster, name]
                if [cluster, name]
                    .iter()
                    .all(|name| made_of(name, 1, 255, is_name_character)) =>
            {
                Some("ecs-service")
            }
            _ => None,
        },
        "ec2" => match by_slash.as_slice() {
            ["instance", instance]
                if instance
                    .strip_prefix("i-")
                    .is_some_and(|hex| is_hex(hex, 8) || is_hex(hex, 17)) =>
            {
                Some("ec2-instance")
            }
            _ => None,
        },
        "rds" => match by_colon.as_slice() {
            [of @ ("db" | "cluster"), name]
                if made_of(name, 1, 63, |c| c.is_ascii_alphanumeric() || c == '-')
                    && name.starts_with(|c: char| c.is_ascii_alphabetic()) =>
            {
                Some(if *of == "db" {
                    "rds-instance"
                } else {
                    "rds-cluster"
                })
            }
            _ => None,
        },
        "autoscaling" => match by_colon.as_slice() {
            ["autoScalingGroup", uuid, name]
                if is_uuid(uuid, false)
                    && name
                        .strip_prefix("autoScalingGroupName/")
                        .is_some_and(|name| {
                            made_of(name, 1, 255, |c| {
                                is_name_character(c) || ".@+=,".contains(c)
                            })
                        }) =>
            {
                Some("autoscaling-group")
            }
            _ => None,
        },
        "lambda" => match by_colon.as_slice() {
            ["function", name] if made_of(name, 1, 64, is_name_character) => {
                Some("lambda-function")
            }
            ["function", name, qualifier] if made_of(name, 1, 64, is_name_character) => {
                if *qualifier == "$LATEST" {
                    None
                } else if !made_of(qualifier, 1, 128, is_name_character) {
                    return None;
                } else if qualifier.chars().all(|c| c.is_ascii_digit()) {
                    // A version is no alias: it never moves.
                    None
                } else {
                    Some("lambda-alias")
                }
            }
            _ => None,
        },
        "sqs" => {
            let name = resource.strip_suffix(".fifo").unwrap_or(resource);
            made_of(name, 1, 80, is_name_character).then_some("sqs-queue")
        }
        "elasticloadbalancing" => {
            let is_name =
                |name: &str| made_of(name, 1, 32, |c| c.is_ascii_alphanumeric() || c == '-');
            match by_slash.as_slice() {
                ["targetgroup", name, hex] if is_name(name) && is_hex(hex, 16) => {
                    Some("elb-target-group")
                }
                ["loadbalancer", "app" | "net", name, hex] if is_name(name) && is_hex(hex, 16) => {
                    Some("elb-load-balancer")
                }
                _ => None,
            }
        }
        "apprunner" => match by_slash.as_slice() {
            ["service", name, hex]
                if made_of(name, 4, 40, is_name_character)
                    && name.starts_with(|c: char| c.is_ascii_alphanumeric())
                    && is_hex(hex, 32) =>
            {
                Some("apprunner-service")
            }
            _ => None,
        },
        "elasticbeanstalk" => match by_slash.as_slice() {
            ["environment", application, name]
                if made_of(application, 1, 100, |c| is_name_character(c) || c == '.')
                    && made_of(name, 4, 40, |c| c.is_ascii_alphanumeric() || c == '-')
                    && !name.starts_with('-')
                    && !name.ends_with('-') =>
            {
                Some("beanstalk-environment")
            }
            _ => None,
        },
        _ => None,
    };
    Some(kind)
}

/// `/subscriptions/<id>/resourceGroups/<group>/providers/<namespace>/<type>/<name>...`, its
/// words in any case as Azure reads them: the kind of resource it names, or `None` when it is
/// no resource ID.
fn read_azure_id(id: &str) -> Option<Option<&'static str>> {
    let segments: Vec<&str> = id.split('/').collect();
    let ["", subscriptions, subscription, groups, group, providers, namespace, rest @ ..] =
        segments.as_slice()
    else {
        return None;
    };
    let is_word = |word: &str, least: usize| {
        made_of(word, least, 64, |c| c.is_ascii_alphanumeric())
            && word.starts_with(|c: char| c.is_ascii_alphabetic())
    };
    let namespace_words: Vec<&str> = namespace.split('.').collect();
    let is_id = (2..=6).contains(&rest.len())
        && rest.len() % 2 == 0
        && subscriptions.eq_ignore_ascii_case("subscriptions")
        && is_uuid(subscription, true)
        && groups.eq_ignore_ascii_case("resourceGroups")
        && made_of(group, 1, 90, |c| {
            c.is_ascii_alphanumeric() || "._()-".contains(c)
        })
        && !group.ends_with('.')
        && providers.eq_ignore_ascii_case("providers")
        && (2..=4).contains(&namespace_words.len())
        && namespace_words.iter().all(|word| is_word(word, 1));
    if !is_id {
        return None;
    }
    let mut type_path = namespace.to_lowercase();
    for pair in rest.chunks(2) {
        let [of, name] = pair else {
            return None;
        };
        let is_name = made_of(name, 1, 260, |c| {
            c.is_ascii_alphanumeric() || "._()-".contains(c)
        });
        if !is_word(of, 1) || !is_name {
            return None;
        }
        type_path.push('/');
        type_path.push_str(&of.to_lowercase());
    }
    Some(match type_path.as_str() {
        "microsoft.web/sites" => Some("app-service"),
        "microsoft.web/serverfarms" => Some("app-service-plan"),
        "microsoft.app/containerapps" => Some("container-app"),
        "microsoft.containerinstance/containergroups" => Some("container-group"),
        "microsoft.compute/virtualmachines" => Some("virtual-machine"),
        "microsoft.compute/virtualmachinescalesets" => Some("vm-scale-set"),
        "microsoft.dbforpostgresql/flexibleservers" => Some("postgresql-flexible-server"),
        "microsoft.dbformysql/flexibleservers" => Some("mysql-flexible-server"),
        "microsoft.sql/servers/failovergroups" => Some("sql-failover-group"),
        _ => None,
    })
}

/// Lowercase letters, digits and `-`, a letter first and no `-` at the end.
fn is_gcp_name(text: &str, most: usize) -> bool {
    made_of(text, 1, most, |c| {
        c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'
    }) && text.starts_with(|c: char| c.is_ascii_lowercase())
        && !text.ends_with('-')
}

/// A Google Cloud region ("us-central1", "europe-west12").
fn is_gcp_region(text: &str) -> bool {
    let Some((area, rest)) = text.split_once('-') else {
        return false;
    };
    let digits = rest.trim_start_matches(|c: char| c.is_ascii_lowercase());
    let is_letters = |text: &str| !text.is_empty() && text.chars().all(|c| c.is_ascii_lowercase());
    is_letters(area)
        && is_letters(&rest[..rest.len() - digits.len()])
        && made_of(digits, 1, 2, |c| c.is_ascii_digit())
}

/// A Google Cloud zone ("us-central1-a").
fn is_gcp_zone(text: &str) -> bool {
    text.rsplit_once('-').is_some_and(|(region, letter)| {
        is_gcp_region(region) && made_of(letter, 1, 1, |c| c.is_ascii_lowercase())
    })
}

/// `//<service>.googleapis.com/projects/<project>/...`, or an App Engine app's under `apps`: the
/// kind of resource it names, or `None` when it is no full resource name.
fn read_full_resource_name(id: &str) -> Option<Option<&'static str>> {
    let segments: Vec<&str> = id.strip_prefix("//")?.split('/').collect();
    let [host, scope, project, rest @ ..] = segments.as_slice() else {
        return None;
    };
    let is_app = *host == "appengine.googleapis.com" && *scope == "apps";
    let is_host = host.strip_suffix(".googleapis.com").is_some_and(|service| {
        made_of(service, 1, 63, |c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'
        }) && service.starts_with(|c: char| c.is_ascii_lowercase())
    });
    let is_project = made_of(project, 1, 20, |c| c.is_ascii_digit())
        || (is_gcp_name(project, 30) && project.len() >= 6);
    let is_name = is_host
        && segments.len() <= 12
        && (is_app || *scope == "projects")
        && is_project
        && segments.iter().skip(1).all(|segment| {
            made_of(segment, 1, 255, |c| {
                c.is_ascii_alphanumeric() || "._~@-".contains(c)
            })
        });
    if !is_name {
        return None;
    }
    let kind = match (*host, rest) {
        ("compute.googleapis.com", ["zones", zone, "instances", name])
            if is_gcp_zone(zone) && is_gcp_name(name, 63) =>
        {
            Some("compute-instance")
        }
        ("compute.googleapis.com", ["zones", zone, "instanceGroupManagers", name])
            if is_gcp_zone(zone) && is_gcp_name(name, 63) =>
        {
            Some("managed-instance-group")
        }
        ("compute.googleapis.com", ["regions", region, "instanceGroupManagers", name])
            if is_gcp_region(region) && is_gcp_name(name, 63) =>
        {
            Some("managed-instance-group")
        }
        ("run.googleapis.com", ["locations", region, "services", name])
            if is_gcp_region(region) && is_gcp_name(name, 49) =>
        {
            Some("cloud-run-service")
        }
        ("cloudsql.googleapis.com" | "sqladmin.googleapis.com", ["instances", name])
            if made_of(name, 1, 98, |c| {
                c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'
            }) && name.starts_with(|c: char| c.is_ascii_lowercase()) =>
        {
            Some("cloud-sql-instance")
        }
        (_, ["services", name])
            if is_app
                && made_of(name, 1, 63, |c| {
                    c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'
                })
                && !name.starts_with('-')
                && !name.ends_with('-') =>
        {
            Some("app-engine-service")
        }
        _ => None,
    };
    Some(kind)
}

/// One `cloud` command, read: its operation on its one resource, or the change a dry run
/// checks.
#[derive(Debug)]
struct Command<'a> {
    provider: Provider,
    operation: &'a Operation,
    resource: Option<Resource>,
    spec: &'a OperationKind,
    is_dry_run: bool,
}

/// Reads `words`, `cloud` first, as one operation on one resource of `provider`, or says why
/// they are not.
fn parse<'a>(
    catalog: &'a Catalog,
    provider: Provider,
    words: &[String],
) -> Result<Command<'a>, String> {
    let program = words.first().map(String::as_str).unwrap_or_default();
    if program != CLOUD_PROGRAM {
        return Err(format!(
            "a cloud command starts with \"{CLOUD_PROGRAM}\" (got {})",
            quoted(program)
        ));
    }
    let Some(word) = words
        .get(1)
        .map(String::as_str)
        .filter(|word| !word.is_empty())
    else {
        return Err(format!(
            "name an operation: \"cloud <operation> RESOURCE [--flag value]\"; {}",
            catalog.operation_list(provider)
        ));
    };
    if word.starts_with('-') {
        return Err(format!(
            "the operation comes right after \"cloud\", before any flag (got {}); {}",
            quoted(word),
            catalog.operation_list(provider)
        ));
    }
    if word == DRY_RUN {
        return parse_dry_run(catalog, provider, words);
    }
    let Some(operation) = catalog.operation(word) else {
        return Err(catalog.unknown_operation(word, provider));
    };
    if !operation.is_available(provider) {
        return Err(format!(
            "cloud {} is not available on {}; {}",
            operation.name,
            provider.name(),
            catalog.operation_list(provider)
        ));
    }

    let given = read_arguments(operation, &words[2..])?;
    let usage = format!("usage: {}", operation.usage(None));
    let resource = match (operation.takes_resource, given.resource) {
        (false, _) => None,
        (true, None) => {
            return Err(format!(
                "cloud {} needs the resource's {}, as the account's inventory lists it ({usage})",
                operation.name,
                provider.id_name()
            ));
        }
        (true, Some(id)) => {
            Some(read_resource_id(provider, id).map_err(|problem| format!("{problem} ({usage})"))?)
        }
    };
    let kind = resource.as_ref().and_then(|resource| resource.kind);
    let shown_kind = || {
        catalog.kind(provider, kind).map_or_else(
            || "this resource".to_string(),
            |known| with_article(&known.display_name),
        )
    };
    let Some(spec) = operation.for_kind(provider, kind) else {
        return Err(format!(
            "cloud {} is not available for {}: on {} it works on {}",
            operation.name,
            shown_kind(),
            provider.name(),
            joined(&operation.kind_names(catalog, provider))
        ));
    };
    if let Some(flag) = given.flags.iter().find(|flag| !flag.applies_to(kind)) {
        return Err(format!(
            "--{} does not apply to {} ({usage})",
            flag.name,
            shown_kind()
        ));
    }
    let missing = operation.flags.iter().find(|flag| {
        flag.required
            && flag.applies_to(kind)
            && !given.flags.iter().any(|given| given.name == flag.name)
    });
    if let Some(flag) = missing {
        return Err(format!(
            "cloud {} needs --{} {}: {} (usage: {})",
            operation.name,
            flag.name,
            flag.value_label,
            flag.description,
            operation.usage(kind)
        ));
    }
    Ok(Command {
        provider,
        operation,
        resource,
        spec,
        is_dry_run: false,
    })
}

/// The flags and the resource's id an operation is given.
struct Arguments<'a, 'w> {
    flags: Vec<&'a Flag>,
    resource: Option<&'w str>,
}

/// Reads what follows an operation's name: its flags, each with a value of its own, and one
/// resource's id.
fn read_arguments<'a, 'w>(
    operation: &'a Operation,
    words: &'w [String],
) -> Result<Arguments<'a, 'w>, String> {
    let usage = format!("usage: {}", operation.usage(None));
    let mut given = Arguments {
        flags: Vec::new(),
        resource: None,
    };
    let mut is_after_double_dash = false;
    let mut words = words.iter().map(String::as_str).peekable();
    while let Some(word) = words.next() {
        if !is_after_double_dash && word == "--" {
            is_after_double_dash = true;
            continue;
        }
        if !is_after_double_dash && word.starts_with('-') && word != "-" {
            let Some(long) = word.strip_prefix("--") else {
                return Err(format!(
                    "cloud takes long flags only, written like \"--count 4\" or \"--count=4\"; {} is not one ({}; {usage})",
                    quoted(word),
                    operation.flag_list()
                ));
            };
            let (name, written_value) = match long.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (long, None),
            };
            let flag = read_flag(operation, name, word, &usage)?;
            if given.flags.iter().any(|given| given.name == flag.name) {
                return Err(format!(
                    "--{} is given more than once; give each flag once ({usage})",
                    flag.name
                ));
            }
            let value = match written_value {
                Some(value) => value,
                // A word that looks like a flag is never a value: it would skip its own check.
                None => match words.next_if(|next| !next.starts_with('-')) {
                    Some(value) => value,
                    None => {
                        let instead = words
                            .peek()
                            .map(|next| format!(", but the next word is {}", quoted(next)))
                            .unwrap_or_default();
                        return Err(format!("--{} needs a value{instead} ({usage})", flag.name));
                    }
                },
            };
            if value.is_empty() {
                return Err(format!("--{} needs a value ({usage})", flag.name));
            }
            if let Some(problem) = flag.value_problem(value) {
                return Err(problem);
            }
            given.flags.push(flag);
            continue;
        }
        if !operation.takes_resource {
            return Err(format!(
                "cloud {} takes no resource (got {}; {usage})",
                operation.name,
                quoted(word)
            ));
        }
        if let Some(first) = given.resource {
            return Err(format!(
                "each cloud command names exactly one resource, but got {} and {} ({usage})",
                quoted(first),
                quoted(word)
            ));
        }
        given.resource = Some(word);
    }
    Ok(given)
}

/// The flag `name` of `operation`, as `word` writes it, or why it has none.
fn read_flag<'a>(
    operation: &'a Operation,
    name: &str,
    word: &str,
    usage: &str,
) -> Result<&'a Flag, String> {
    let find = |name: &str| operation.flags.iter().find(|flag| flag.name == name);
    let is_spelled_as_one = name.split('-').enumerate().all(|(index, part)| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
            && (index > 0 || part.starts_with(|c: char| c.is_ascii_lowercase()))
    });
    if !is_spelled_as_one {
        return Err(match find(&name.to_lowercase().replace('_', "-")) {
            Some(known) => format!(
                "flags are lowercase words joined by dashes: write --{}, not {}",
                known.name,
                quoted(&format!("--{name}"))
            ),
            None => format!(
                "{} is not a flag cloud knows ({}; {usage})",
                quoted(word),
                operation.flag_list()
            ),
        });
    }
    if let Some(flag) = find(name) {
        return Ok(flag);
    }
    let operation_name = &operation.name;
    Err(if name == DRY_RUN {
        if operation.is_change() {
            format!(
                "a dry run is a command of its own: write \"cloud {DRY_RUN} {operation_name} RESOURCE ...\", the change exactly as it would run, without --{DRY_RUN}"
            )
        } else {
            format!(
                "cloud {operation_name} changes nothing, so it has nothing to dry-run: run it without --{DRY_RUN}"
            )
        }
    } else if FLAGS_OF_OTHER_TOOLS.contains(&name) {
        format!(
            "--{name} is not available: the Cloud AI agent acts in its own account with its own role, and the resource's id already says where it is ({})",
            operation.flag_list()
        )
    } else {
        format!("{}, not --{name} ({usage})", operation.flag_list())
    })
}

/// `cloud dry-run <change> RESOURCE [--flag value]...`: the change, read and refused as it would
/// be, checked and never made.
fn parse_dry_run<'a>(
    catalog: &'a Catalog,
    provider: Provider,
    words: &[String],
) -> Result<Command<'a>, String> {
    let usage = format!(
        "\"{CLOUD_PROGRAM} {DRY_RUN} <change> RESOURCE [--flag value]\", the change exactly as it would run"
    );
    let Some(change) = words
        .get(2)
        .map(String::as_str)
        .filter(|word| !word.is_empty())
    else {
        let changes: Vec<&str> = catalog
            .operations
            .iter()
            .filter(|operation| operation.is_change() && operation.is_available(provider))
            .map(|operation| operation.name.as_str())
            .collect();
        return Err(format!(
            "name the change to check: {usage}; the changes on {} are {}",
            provider.name(),
            changes.join(", ")
        ));
    };
    if change == DRY_RUN {
        return Err(format!(
            "a dry run checks one change, never another dry run: {usage}"
        ));
    }
    if change.starts_with('-') {
        return Err(format!(
            "the change comes right after \"{DRY_RUN}\", before any flag (got {}): {usage}",
            quoted(change)
        ));
    }
    let mut of_the_change = vec![CLOUD_PROGRAM.to_string()];
    of_the_change.extend_from_slice(&words[2..]);
    let changed = parse(catalog, provider, &of_the_change)
        .map_err(|problem| format!("the dry run's change is refused: {problem}"))?;
    if !changed.operation.is_change() || changed.resource.is_none() {
        return Err(format!(
            "cloud {} changes nothing, so it has nothing to dry-run: run it as it is",
            changed.operation.name
        ));
    }
    Ok(Command {
        is_dry_run: true,
        ..changed
    })
}

/// What the policy says of one command.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Verdict {
    tier: Tier,
    reason: String,
}

/// `CloudCommandPolicy.evaluateArgv`: how much `words` would change, and why.
fn evaluate(catalog: &Catalog, provider: Provider, words: &[String]) -> Verdict {
    let denied = |reason: String| Verdict {
        tier: Tier::Denied,
        reason,
    };
    // A `*` written out can make a command longer than one may be.
    if words.iter().map(|word| js::length(word)).sum::<usize>() > MAX_COMMAND_LENGTH {
        return denied(format!(
            "Command exceeds the {MAX_COMMAND_LENGTH}-character limit."
        ));
    }
    let command = match parse(catalog, provider, words) {
        Ok(command) => command,
        Err(problem) => return denied(problem),
    };
    let operation = &command.operation.name;
    let subject = match &command.resource {
        None => format!("this {} account", command.provider.name()),
        Some(resource) => catalog.kind(command.provider, resource.kind).map_or_else(
            || "one resource".to_string(),
            |kind| format!("one {}", kind.display_name),
        ),
    };
    let api_call = &command.spec.api_call;
    if command.is_dry_run {
        return Verdict {
            tier: Tier::Read,
            reason: format!(
                "cloud {DRY_RUN} {operation} changes nothing: the Cloud AI agent checks that change on {subject} as it would make it and reads the value it would replace, then stops before {api_call}"
            ),
        };
    }
    let summary = &command.operation.summary;
    let reason = match command.spec.tier {
        Tier::Read => format!(
            "cloud {operation} is a live read that changes nothing: it {summary} ({api_call})"
        ),
        Tier::SafeWrite => {
            format!("cloud {operation} changes {subject} only, with {api_call}: it {summary}")
        }
        Tier::RiskyWrite | Tier::Denied => format!(
            "cloud {operation} changes {subject} only, with {api_call}{}: it {summary}",
            if command.spec.requires_human {
                ", and a person always approves it"
            } else {
                ""
            }
        ),
    };
    Verdict {
        tier: command.spec.tier,
        reason,
    }
}

/// Why the entry `words`, shown as `shown`, can never pre-approve a change in `provider`, or
/// `None` when some command it matches is one (`evaluateWithStandIns` and the verdict on it).
pub fn entry_problem(provider: Provider, words: &[String], shown: &str) -> Option<String> {
    let catalog = &*CATALOG;
    let wildcards: Vec<usize> = words
        .iter()
        .enumerate()
        .filter(|(_, word)| *word == WILDCARD)
        .map(|(index, _)| index)
        .collect();
    let stand_ins: Vec<&str> = GENERIC_STAND_INS
        .into_iter()
        .chain(catalog.stand_ins(provider).iter().map(String::as_str))
        .collect();
    let combinations = wildcards
        .iter()
        .try_fold(1usize, |count, _| count.checked_mul(stand_ins.len()))
        .unwrap_or(usize::MAX)
        .min(MAX_WILDCARD_COMBINATIONS);

    let mut first: Option<Verdict> = None;
    let mut read: Option<Verdict> = None;
    for combination in 0..combinations {
        let mut concrete = words.to_vec();
        // The last `*` turns fastest, as digits do.
        let mut rest = combination;
        for at in wildcards.iter().rev() {
            concrete[*at] = stand_ins[rest % stand_ins.len()].to_string();
            rest /= stand_ins.len();
        }
        let verdict = evaluate(catalog, provider, &concrete);
        match verdict.tier {
            Tier::SafeWrite | Tier::RiskyWrite => return None,
            Tier::Read if read.is_none() => read = Some(verdict.clone()),
            Tier::Read | Tier::Denied => {}
        }
        first.get_or_insert(verdict);
    }
    if let Some(read) = read {
        return Some(format!(
            "\"{shown}\" is a read-only command ({}). Reads never need approval, so an allowlist entry for one pre-approves nothing.",
            read.reason
        ));
    }
    Some(format!(
        "\"{shown}\" can never match a command that runs: {}.",
        first.map_or_else(
            || "the command policy refuses it".to_string(),
            |verdict| verdict.reason
        )
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_catalog_is_read_whole() -> Result<(), serde_json::Error> {
        let catalog: Catalog = serde_json::from_str(include_str!("cloud_catalog.json"))?;
        assert_eq!(catalog.operations.len(), CATALOG.operations.len());
        assert!(catalog.operations.len() > 10);
        for provider in [Provider::Aws, Provider::Azure, Provider::Gcp] {
            assert!(catalog.kinds.iter().any(|kind| kind.provider == provider));
            assert!(!catalog.stand_ins(provider).is_empty());
            for id in catalog.stand_ins(provider) {
                assert!(
                    read_resource_id(provider, id).is_ok_and(|resource| resource.kind.is_some()),
                    "{id}"
                );
            }
        }
        // Every kind an operation names is one the catalog describes.
        for spec in catalog
            .operations
            .iter()
            .flat_map(|operation| &operation.kinds)
            .filter(|spec| spec.kind != "*")
        {
            assert!(
                catalog.kind(spec.provider, Some(&spec.kind)).is_some(),
                "{spec:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_region_or_a_zone_is_spelled_as_its_cloud_spells_it() {
        for region in [
            "us-east-1",
            "us-gov-west-1",
            "us-isob-east-1",
            "ap-southeast-12",
        ] {
            assert!(is_aws_region(region), "{region}");
        }
        for region in [
            "useast1",
            "us-east",
            "us-gov-x-y-1",
            "US-EAST-1",
            "us-east-123",
        ] {
            assert!(!is_aws_region(region), "{region}");
        }
        for region in ["us-central1", "europe-west12", "northamerica-northeast1"] {
            assert!(is_gcp_region(region), "{region}");
        }
        for region in [
            "us-central",
            "us-1",
            "central1",
            "us-central123",
            "us-central1a",
        ] {
            assert!(!is_gcp_region(region), "{region}");
        }
        assert!(is_gcp_zone("us-central1-a"));
        assert!(!is_gcp_zone("us-central1"));
        assert!(!is_gcp_zone("us-central1-ab"));
    }

    #[test]
    fn a_kind_takes_the_article_it_is_read_with() {
        assert_eq!(with_article("ECS service"), "an ECS service");
        assert_eq!(with_article("RDS instance"), "an RDS instance");
        assert_eq!(with_article("container group"), "a container group");
        assert_eq!(with_article("SQL failover group"), "a SQL failover group");
    }

    #[test]
    fn cloud_catalog_parse_and_evaluate_error_paths_cover_remaining_branches() {
        let catalog = &*CATALOG;
        let to_words = |s: &str| s.split_whitespace().map(str::to_string).collect::<Vec<_>>();
        for bad in [
            "aws ec2 describe",
            "cloud",
            "cloud describe",
            "cloud dry-run",
            "cloud dry-run dry-run stop i-123",
            "cloud dry-run --region us-east-1",
            "cloud dry-run describe i-123",
            "cloud stop i-123 --bogus-flag val",
        ] {
            let verdict = evaluate(catalog, Provider::Aws, &to_words(bad));
            assert_eq!(
                verdict.tier,
                Tier::Denied,
                "expected Denied for '{bad}': {verdict:?}"
            );
        }
        // Oversized command length refusal
        let huge = vec!["cloud".to_string(), "a".repeat(MAX_COMMAND_LENGTH + 5)];
        assert_eq!(evaluate(catalog, Provider::Aws, &huge).tier, Tier::Denied);
    }
}
