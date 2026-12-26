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

mod catalog_tables;
mod resource_ids;

use catalog_tables::{ALIASES_OF_CHANGES, NEVER_OPERATIONS};
pub use catalog_tables::{CLOUD_OPERATIONS, CLOUD_RESOURCE_KINDS};
pub(crate) use resource_ids::json_string;
pub use resource_ids::{
    get_cloud_write_target, is_cloud_account_id, is_same_cloud_resource_id,
    parse_cloud_resource_id, quote_cloud_word, ParsedCloudResource, CLOUD_MAX_RESOURCE_ID_LENGTH,
};
use resource_ids::{is_digits, is_lower_alnum, made_of};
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

pub(super) const READ: ResourceCommandTier = ResourceCommandTier::Read;
pub(super) const SAFE: ResourceCommandTier = ResourceCommandTier::SafeWrite;
pub(super) const RISKY: ResourceCommandTier = ResourceCommandTier::RiskyWrite;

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

/// The longest first line the server reads a replaced value, a dry run's verdict or a write path
/// from (`MAX_REPLACED_VALUE_LINE_LENGTH`), in UTF-16 code units.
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

/// `output` without its first line, when that starts with `prefix`.
fn without_first_line<'o>(output: &'o str, prefix: &str) -> &'o str {
    if !output.starts_with(prefix) {
        return output;
    }
    output.split_once('\n').map_or("", |(_, rest)| rest)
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
    without_first_line(output, CLOUD_DRY_RUN_PREFIX)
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

impl CloudWritePathState {
    const ALL: [Self; 3] = [Self::Usable, Self::Unset, Self::Unusable];

    pub const fn as_str(self) -> &'static str {
        match self {
            CloudWritePathState::Usable => "usable",
            CloudWritePathState::Unset => "unset",
            CloudWritePathState::Unusable => "unusable",
        }
    }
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

impl CloudWritePathProblem {
    const ALL: [Self; 3] = [
        Self::CannotSignIn,
        Self::UnreadableSetting,
        Self::AnotherAccount,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            CloudWritePathProblem::CannotSignIn => "cannot-sign-in",
            CloudWritePathProblem::UnreadableSetting => "unreadable-setting",
            CloudWritePathProblem::AnotherAccount => "another-account",
        }
    }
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
    let state = path.state.as_str();
    if path.state != CloudWritePathState::Unusable {
        return format!("{CLOUD_WRITE_PATH_PREFIX}{{\"state\":\"{state}\"}}");
    }
    let problem = path.problem.unwrap_or(CloudWritePathProblem::CannotSignIn);
    let problem = problem.as_str();
    format!("{CLOUD_WRITE_PATH_PREFIX}{{\"state\":\"{state}\",\"problem\":\"{problem}\"}}")
}

/// What `cloud whoami`'s output says of the write path, from its first line
/// (`readCloudWritePath`); none when it says nothing (an older agent, another command) or the
/// line cannot be read. An unusable one always has a problem.
pub fn read_cloud_write_path(output: &str) -> Option<CloudWritePath> {
    let line = first_line_object(output, CLOUD_WRITE_PATH_PREFIX)?;
    let says = |key: &str| line.get(key).and_then(Value::as_str);
    let state = says("state")?;
    let state = CloudWritePathState::ALL
        .into_iter()
        .find(|known| known.as_str() == state)?;
    if state != CloudWritePathState::Unusable {
        return Some(CloudWritePath {
            state,
            problem: None,
        });
    }
    let problem = says("problem")?;
    let problem = CloudWritePathProblem::ALL
        .into_iter()
        .find(|known| known.as_str() == problem)?;
    Some(CloudWritePath {
        state,
        problem: Some(problem),
    })
}

/// `cloud whoami`'s output without its write-path line, as a person reads it
/// (`withoutCloudWritePath`).
pub fn without_cloud_write_path(output: &str) -> &str {
    without_first_line(output, CLOUD_WRITE_PATH_PREFIX)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn s(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_string()).collect()
    }

    #[test]
    fn cloud_catalog_helpers_names_and_integer_flags() -> Result<(), String> {
        assert!(!cloud_operation_names().is_empty());
        let changes = cloud_change_operation_names();
        assert!(!changes.is_empty());
        assert!(!changes.contains(&"whoami"));

        // get_cloud_integer_flag returns explicit value or flag default or None.
        let cmd = parse_cloud_command(
            CloudProvider::Aws,
            &s(&[
                "cloud",
                "scale-out",
                "arn:aws:ecs:us-east-1:123456789012:service/prod/web",
                "--count",
                "3",
            ]),
        )?;
        assert_eq!(get_cloud_integer_flag(&cmd, "count"), Some(3));
        assert_eq!(get_cloud_integer_flag(&cmd, "nonexistent"), None);

        // Dry run parses with dry_run_of populated and guides render for every provider.
        let dry_cmd = parse_cloud_command(
            CloudProvider::Aws,
            &s(&[
                "cloud",
                "dry-run",
                "scale-out",
                "arn:aws:ecs:us-east-1:123456789012:service/prod/web",
                "--count",
                "3",
            ]),
        )?;
        assert!(is_cloud_dry_run(&dry_cmd));
        for provider in [CloudProvider::Aws, CloudProvider::Azure, CloudProvider::Gcp] {
            assert!(!get_cloud_read_command_guide(provider).is_empty());
            assert!(!get_cloud_write_command_guide(provider).is_empty());
        }

        // CloudProvider::of maps every cloud resource type and returns None otherwise.
        assert_eq!(
            CloudProvider::of(AiResourceType::AwsAccount),
            Some(CloudProvider::Aws)
        );
        assert_eq!(
            CloudProvider::of(AiResourceType::AzureSubscription),
            Some(CloudProvider::Azure)
        );
        assert_eq!(
            CloudProvider::of(AiResourceType::GoogleCloudProject),
            Some(CloudProvider::Gcp)
        );
        assert_eq!(CloudProvider::of(AiResourceType::Host), None);

        // Empty / wrong-program commands fail cleanly; undo of read op returns Nothing.
        assert!(parse_cloud_command(CloudProvider::Aws, &[]).is_err());
        assert!(parse_cloud_command(CloudProvider::Aws, &s(&["aws", "whoami"])).is_err());
        let whoami = parse_cloud_command(CloudProvider::Aws, &s(&["cloud", "whoami"]))?;
        assert!(!is_cloud_dry_run(&whoami));
        assert!(matches!(
            get_cloud_undo_command(&whoami, &BTreeMap::new()),
            CloudUndoResult::Nothing(_)
        ));
        Ok(())
    }
}
