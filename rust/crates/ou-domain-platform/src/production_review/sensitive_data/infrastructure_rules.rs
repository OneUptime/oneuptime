//! Infrastructure code that leaves a store open (Node's
//! `ProductionReview/SensitiveData/InfrastructureRules.ts` at `9d77202ce4e`).
//!
//! Every check of Data Security's catalog that a file can show has a rule here: a bucket or a
//! database made public, its encryption, backups or access logging turned off, a firewall opened
//! to every address on a database's port, a snapshot shared. Each rule reads one setting of a
//! line the pull request adds - in Terraform and OpenTofu, CloudFormation (and SAM), Bicep and
//! ARM, Kubernetes manifests, Pulumi and the AWS CDK - by its key, whatever case the language
//! writes it in: `publicly_accessible`, `PubliclyAccessible` and `publiclyAccessible` are one key.
//!
//! A setting is read with what it sits in, as far as its hunk shows it: the resource
//! ("aws_s3_bucket.assets"), the block (`versioning`, `ingress`), and the settings beside it - so
//! a security group opened to 0.0.0.0/0 on port 443 is a web server's, and is left alone, while
//! one on 5432 is a database's. Each candidate keeps the names its resource is known by in the
//! diff, so the project's store it is can be found. Read in tests and fixtures too: a module's
//! test that opens a bucket to the world still ships the module.
//!
//! Pure: no IO, and every line read code unit by code unit.

use std::collections::HashMap;

use ou_ai::production_review::sensitive_report::{
    ProductionReviewLeakSuggestionJson, SensitiveDataLeakKind, PUBLIC_STORE_CHECK_IDS,
    SENSITIVE_DATA_LIMITS,
};
use ou_code_host::declared_code::{is_declared_code_path, DeclaredCodeKind};
use ou_data_classifier::js::{JsStr, JsString};
use ou_database_agent::js::utf16_prefix;

use super::candidate::SensitiveDataCandidate;
use super::patch::{
    extension_of, file_name_of_path, indent_of, is_marked_not_sensitive, read_new_lines, PatchLine,
    PatchLineKind,
};
use crate::data_security::risk::Sensitivity;

/// What kind of infrastructure code a file is (`InfrastructureCodeKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InfrastructureCodeKind {
    Terraform,
    CloudFormation,
    Bicep,
    Arm,
    Kubernetes,
    Pulumi,
    Cdk,
}

impl InfrastructureCodeKind {
    /// What it is called in a sentence: "in Terraform" (`INFRASTRUCTURE_CODE_NAMES`).
    pub const fn name(self) -> &'static str {
        match self {
            Self::Terraform => "Terraform",
            Self::CloudFormation => "CloudFormation",
            Self::Bicep => "Bicep",
            Self::Arm => "an ARM template",
            Self::Kubernetes => "Kubernetes",
            Self::Pulumi => "Pulumi",
            Self::Cdk => "the AWS CDK",
        }
    }
}

const YAML_EXTENSIONS: &[&str] = &["yaml", "yml"];

const PROGRAM_EXTENSIONS: &[&str] = &["ts", "tsx", "js", "mjs", "cjs", "py", "go", "cs", "java"];

/// `mentions`: whether any line the hunks show holds one of `texts`, in lower case.
fn mentions(lines: &[PatchLine], texts: &[&str]) -> bool {
    lines.iter().any(|line| {
        let lower = line.text.to_lowercase();
        texts.iter().any(|text| lower.contains(text))
    })
}

/// `getInfrastructureKind`: what kind of infrastructure code a file is, from its path and what
/// its hunks show - none for a file that is none.
pub fn infrastructure_kind(path: &str, lines: &[PatchLine]) -> Option<InfrastructureCodeKind> {
    let extension = extension_of(path);
    let extension = extension.as_str();
    let name = file_name_of_path(path);
    if is_declared_code_path(path, DeclaredCodeKind::Terraform) {
        return Some(InfrastructureCodeKind::Terraform);
    }
    if is_declared_code_path(path, DeclaredCodeKind::Bicep) {
        return Some(InfrastructureCodeKind::Bicep);
    }
    let is_yaml = YAML_EXTENSIONS.contains(&extension);
    if is_yaml && name.starts_with("pulumi.") {
        return Some(InfrastructureCodeKind::Pulumi);
    }
    if is_yaml || extension == "json" || extension == "template" {
        if mentions(lines, &["awstemplateformatversion", "aws::"]) {
            return Some(InfrastructureCodeKind::CloudFormation);
        }
        if extension == "json" && mentions(lines, &["deploymenttemplate.json", "\"microsoft."]) {
            return Some(InfrastructureCodeKind::Arm);
        }
        if is_yaml && mentions(lines, &["apiversion:"]) && mentions(lines, &["kind:"]) {
            return Some(InfrastructureCodeKind::Kubernetes);
        }
        return None;
    }
    if PROGRAM_EXTENSIONS.contains(&extension) {
        if mentions(lines, &["@pulumi/", "import pulumi", "github.com/pulumi/"]) {
            return Some(InfrastructureCodeKind::Pulumi);
        }
        if mentions(
            lines,
            &[
                "aws-cdk-lib",
                "@aws-cdk/",
                "aws_cdk",
                "software.amazon.awscdk",
            ],
        ) {
            return Some(InfrastructureCodeKind::Cdk);
        }
    }
    None
}

/// One setting a line writes: its key, and its value as written (`InfrastructureSetting`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InfrastructureSetting {
    pub key: String,
    /// The key in lower case, without "_", "-", quotes, a "$" or a space: one per language.
    pub normalized_key: String,
    /// The value as the line writes it, and where it starts on the line (in code units).
    pub raw_value: String,
    pub value_start: usize,
    /// The value in lower case, without quotes, a trailing comma or a comment.
    pub value: String,
}

/// `normalizeKey`.
pub fn normalize_key(key: &str) -> String {
    key.to_lowercase()
        .chars()
        .filter(|character| !matches!(character, '_' | '-' | '"' | '\'' | '$' | ' '))
        .collect()
}

/// `trimRawValue`: a raw value without what follows it on the line - a comma, a comment.
pub fn trim_raw_value(raw_value: &str) -> String {
    let units = JsString::from(raw_value);
    let mut raw = units.as_js().trim().to_string();
    for comment in [" #", " //"] {
        let held = JsString::from(raw.as_str());
        if let Some(at) = held.as_js().index_of(comment, 0) {
            raw = held.as_js().slice_to(at).trim().to_string();
        }
    }
    while raw.ends_with(',') || raw.ends_with(';') {
        raw.pop();
        raw = JsString::from(raw.as_str()).as_js().trim().to_string();
    }
    raw
}

/// `normalizeValue`: a value without its quotes, comma or comment, in lower case.
pub fn normalize_value(raw: &str) -> String {
    let value = trim_raw_value(raw);
    let units = JsString::from(value.as_str());
    let units = units.as_js();
    let is_quoted = units.len() >= 2
        && ((value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with('\'') && value.ends_with('\''))
            || (value.starts_with('`') && value.ends_with('`')));
    let unquoted = if is_quoted {
        units.slice(1, units.len() - 1)
    } else {
        units
    };
    unquoted.trim().to_lower_case().to_string()
}

/// A key and where it ends.
struct Key {
    key: String,
    end: usize,
}

/// `readKey`: a key's name at `from`, bare or quoted, and where it ends.
fn read_key(text: JsStr<'_>, from: usize) -> Option<Key> {
    let quote = text.at(from);
    if matches!(quote, Some(0x22 | 0x27)) {
        let close = text.index_of_unit(quote.unwrap_or(0), from + 1)?;
        if close - from > 120 {
            return None;
        }
        return Some(Key {
            key: text.slice(from + 1, close).to_string(),
            end: close + 1,
        });
    }
    let mut index = from;
    while index < text.len() && index - from <= 120 {
        // A Kubernetes annotation's key holds "/": service.beta.kubernetes.io/...
        let is_key = text.at(index).is_some_and(|code| {
            matches!(
                code,
                0x30..=0x39 | 0x41..=0x5a | 0x61..=0x7a | 0x5f | 0x2d | 0x2e | 0x24 | 0x2f
            )
        });
        if !is_key {
            break;
        }
        index += 1;
    }
    (index > from).then(|| Key {
        key: text.slice(from, index).to_string(),
        end: index,
    })
}

fn skip_blanks(text: JsStr<'_>, from: usize) -> usize {
    let mut index = from;
    while index < text.len() && matches!(text.at(index), Some(0x20 | 0x09)) {
        index += 1;
    }
    index
}

/// `readSetting`: the setting a line writes - `key = value`, `key: value`, `"key": value`,
/// `key=value,`, `- key: value` - or none for a line that writes none.
pub fn read_setting(text: &str) -> Option<InfrastructureSetting> {
    let units = JsString::from(text);
    let units = units.as_js();
    let indent = indent_of(units);
    let is_list_item = units.at(indent) == Some(0x2d) && units.at(indent + 1) == Some(0x20);
    let read = read_key(
        units,
        if is_list_item {
            skip_blanks(units, indent + 1)
        } else {
            indent
        },
    )?;
    let at = skip_blanks(units, read.end);
    let separator = units.at(at);
    let following = units.at(at + 1);
    if separator != Some(0x3d) && separator != Some(0x3a) {
        return None;
    }
    // "==" is a comparison, "=>" an arrow, "::" a path: no setting.
    if (separator == Some(0x3d) && matches!(following, Some(0x3d | 0x3e)))
        || (separator == Some(0x3a) && following == Some(0x3a))
    {
        return None;
    }
    let value_start = skip_blanks(units, at + 1);
    let raw_value = units.slice_from(value_start).to_string();
    Some(InfrastructureSetting {
        normalized_key: normalize_key(&read.key),
        key: read.key,
        value: normalize_value(&raw_value),
        raw_value,
        value_start,
    })
}

/// What a line sits in, as far as its hunk shows it (`SettingContext`).
#[derive(Debug, Clone)]
pub struct SettingContext<'a> {
    /// The blocks around it, nearest last, each as [`normalize_key`] reads its name.
    pub blocks: &'a [String],
    /// Its resource's type and name, when its hunk shows them.
    pub resource_type: &'a str,
    pub resource_label: &'a str,
    /// The settings beside it: in the same block of the same hunk.
    pub siblings: &'a [InfrastructureSetting],
    /// Every setting its hunk shows.
    pub hunk_settings: &'a [InfrastructureSetting],
}

#[derive(Debug, Clone, Default)]
struct LineContext {
    blocks: Vec<String>,
    block_key: String,
    resource_type: String,
    resource_label: String,
}

#[derive(Debug, Clone)]
struct Resource {
    resource_type: String,
    label: String,
}

#[derive(Debug, Clone)]
struct OpenBlock {
    name: String,
    resource: Option<Resource>,
}

/// The deepest blocks a line's context names: a line of a thousand "{" is counted past this
/// depth, never kept, so every line's context stays this short.
const MAX_BLOCK_DEPTH: usize = 32;

/// `blockNameOf`: a block's opening line's name - what is before its "{" - as a key.
fn block_name_of(header: &str) -> String {
    let mut name = JsString::from(header).as_js().trim().to_string();
    while name.ends_with('=') || name.ends_with(':') {
        name.pop();
        name = JsString::from(name.as_str()).as_js().trim().to_string();
    }
    let normalized = normalize_key(&name);
    utf16_prefix(&normalized, 200).to_string()
}

/// `readQuoted`: the first `count` strings in `quote`s.
fn read_quoted(text: JsStr<'_>, quote: char, count: usize) -> Vec<String> {
    let mut found = Vec::new();
    let mut from = 0;
    let quote_unit = u16::try_from(u32::from(quote)).unwrap_or(0);
    while found.len() < count {
        let Some(open) = text.index_of_unit(quote_unit, from) else {
            break;
        };
        let Some(close) = text.index_of_unit(quote_unit, open + 1) else {
            break;
        };
        found.push(text.slice(open + 1, close).to_string());
        from = close + 1;
    }
    found
}

/// `readResourceHeader`: the resource a block opens, from its header - Terraform's `resource
/// "aws_s3_bucket" "assets" {`, Bicep's `resource store
/// 'Microsoft.Storage/storageAccounts@2023-01-01' = {`, a program's `new aws.s3.Bucket("assets", {`.
fn read_resource_header(header: &str) -> Option<Resource> {
    let trimmed = JsString::from(header).as_js().trim().to_string();
    let units = JsString::from(trimmed.as_str());
    let units = units.as_js();
    if trimmed.starts_with("resource ") || trimmed.starts_with("data ") {
        let double_quoted = read_quoted(units, '"', 2);
        if double_quoted.len() == 2 {
            return Some(Resource {
                resource_type: double_quoted[0].clone(),
                label: double_quoted[1].clone(),
            });
        }
        let single_quoted = read_quoted(units, '\'', 1);
        if let Some(first) = single_quoted.first() {
            let before = units
                .index_of("'", 0)
                .map_or(units, |at| units.slice_to(at))
                .trim()
                .to_string();
            let label = before
                .split(' ')
                .next_back()
                .unwrap_or_default()
                .to_string();
            return Some(Resource {
                resource_type: first.split('@').next().unwrap_or_default().to_string(),
                label,
            });
        }
        return None;
    }
    let new_at = units.index_of("new ", 0)?;
    let rest = units.slice_from(new_at + 4);
    let paren = rest.index_of("(", 0).filter(|paren| *paren > 0)?;
    let arguments = rest.slice_from(paren);
    let label = read_quoted(arguments, '"', 1)
        .into_iter()
        .chain(read_quoted(arguments, '\'', 1))
        .find(|label| !label.is_empty())
        .unwrap_or_default();
    Some(Resource {
        resource_type: rest.slice_to(paren).trim().to_string(),
        label,
    })
}

struct Braces {
    leading_closes: usize,
    opens: usize,
    closes: usize,
}

/// `readBraces`: the "{" and "}" of a line, outside its strings and comments - how many it
/// starts with ("}", "},", "})"), and how many it opens and closes after.
fn read_braces(text: &str) -> Braces {
    let units = JsString::from(text);
    let units = units.as_js();
    let mut braces = Braces {
        leading_closes: 0,
        opens: 0,
        closes: 0,
    };
    let mut quote: Option<u16> = None;
    let mut is_leading = true;
    let mut index = 0;
    while index < units.len() {
        let character = units.at(index).unwrap_or(0);
        if let Some(open) = quote {
            if character == 0x5c {
                index += 1;
            } else if character == open {
                quote = None;
            }
            index += 1;
            continue;
        }
        if character == 0x20 || character == 0x09 {
            index += 1;
            continue;
        }
        if character == 0x7d && is_leading {
            braces.leading_closes += 1;
            index += 1;
            continue;
        }
        if !matches!(character, 0x2c | 0x29 | 0x5d) {
            is_leading = false;
        }
        if matches!(character, 0x22 | 0x27 | 0x60) {
            quote = Some(character);
        } else if character == 0x23 || (character == 0x2f && units.at(index + 1) == Some(0x2f)) {
            break;
        } else if character == 0x7b {
            braces.opens += 1;
        } else if character == 0x7d {
            braces.closes += 1;
        }
        index += 1;
    }
    braces
}

/// `readBraceContexts`: what each line sits in, for a language of braces (Terraform, Bicep,
/// JSON, a program) - the blocks open around it and its resource, read hunk by hunk.
fn read_brace_contexts(lines: &[PatchLine]) -> Vec<LineContext> {
    let mut contexts = Vec::with_capacity(lines.len());
    let mut stack: Vec<OpenBlock> = Vec::new();
    // The blocks open past MAX_BLOCK_DEPTH: counted, not kept.
    let mut deeper: usize = 0;
    let mut hunk: Option<usize> = None;
    let open = |stack: &mut Vec<OpenBlock>, deeper: &mut usize, block: OpenBlock| {
        if stack.len() < MAX_BLOCK_DEPTH {
            stack.push(block);
        } else {
            *deeper += 1;
        }
    };
    let close = |stack: &mut Vec<OpenBlock>, deeper: &mut usize| {
        if *deeper > 0 {
            *deeper -= 1;
        } else {
            stack.pop();
        }
    };
    for line in lines {
        if hunk != Some(line.hunk) {
            hunk = Some(line.hunk);
            stack.clear();
            deeper = 0;
        }
        let braces = read_braces(&line.text);
        for _ in 0..braces.leading_closes {
            close(&mut stack, &mut deeper);
        }
        let resource = stack.iter().rev().find_map(|block| block.resource.clone());
        let blocks: Vec<String> = stack.iter().map(|block| block.name.clone()).collect();
        contexts.push(LineContext {
            block_key: blocks.join("/"),
            blocks,
            resource_type: resource
                .as_ref()
                .map(|resource| resource.resource_type.clone())
                .unwrap_or_default(),
            resource_label: resource.map(|resource| resource.label).unwrap_or_default(),
        });
        if braces.opens > 0 {
            let units = JsString::from(line.text.as_str());
            let header = units
                .as_js()
                .index_of("{", 0)
                .map_or(units.as_js(), |at| units.as_js().slice_to(at))
                .to_string();
            open(
                &mut stack,
                &mut deeper,
                OpenBlock {
                    name: block_name_of(&header),
                    resource: read_resource_header(&header),
                },
            );
            for _ in 1..braces.opens {
                open(
                    &mut stack,
                    &mut deeper,
                    OpenBlock {
                        name: String::new(),
                        resource: None,
                    },
                );
            }
        }
        // What the line opened and closed again ("{ ... }") stays closed.
        for _ in 0..braces.closes {
            close(&mut stack, &mut deeper);
        }
    }
    contexts
}

/// `readYamlContexts`: what each line sits in, for YAML (CloudFormation, Kubernetes, Pulumi) -
/// the keys of the mappings it is indented under, and its resource: a CloudFormation resource's
/// `Type:` beside its Properties, a Kubernetes document's `kind:`.
fn read_yaml_contexts(lines: &[PatchLine]) -> Vec<LineContext> {
    let mut contexts = Vec::with_capacity(lines.len());
    let mut stack: Vec<(usize, String)> = Vec::new();
    let mut hunk: Option<usize> = None;
    // A resource's type, by the path of the mapping it is set in.
    let mut type_by_path: HashMap<String, String> = HashMap::new();
    let mut kind = String::new();
    for line in lines {
        if hunk != Some(line.hunk) {
            hunk = Some(line.hunk);
            stack.clear();
            type_by_path.clear();
            kind.clear();
        }
        let units = JsString::from(line.text.as_str());
        let units = units.as_js();
        let trimmed = units.trim();
        if trimmed == "---" {
            stack.clear();
            type_by_path.clear();
            kind.clear();
            contexts.push(LineContext::default());
            continue;
        }
        let indent = indent_of(units);
        if !trimmed.is_empty() && !trimmed.starts_with("#") {
            while stack.last().is_some_and(|(open, _)| *open >= indent) {
                stack.pop();
            }
        }
        let blocks: Vec<String> = stack.iter().map(|(_, name)| name.clone()).collect();
        let block_key = blocks.join("/");
        let mut resource_type = kind.clone();
        let mut resource_label = String::new();
        for depth in (1..=blocks.len()).rev() {
            if let Some(found) = type_by_path
                .get(&blocks[..depth].join("/"))
                .filter(|found| !found.is_empty())
            {
                resource_type = found.clone();
                resource_label = blocks[depth - 1].clone();
                break;
            }
        }
        contexts.push(LineContext {
            blocks: blocks.clone(),
            block_key: block_key.clone(),
            resource_type,
            resource_label,
        });
        let Some(setting) = read_setting(&line.text) else {
            continue;
        };
        if setting.normalized_key == "type" && setting.value.contains("::") {
            type_by_path.insert(block_key, setting.value.clone());
        }
        if setting.normalized_key == "kind" && blocks.is_empty() {
            kind = setting.value.clone();
        }
        // A mapping's key, with what it holds on the lines under it.
        if matches!(setting.value.as_str(), "" | "|" | ">") {
            let is_list_item = units.at(indent) == Some(0x2d);
            // Deeper than MAX_BLOCK_DEPTH, a line is read in the deepest kept.
            if stack.len() < MAX_BLOCK_DEPTH {
                stack.push((
                    if is_list_item { indent + 2 } else { indent },
                    setting.normalized_key,
                ));
            }
        }
    }
    contexts
}

/// The ports a store listens on: a firewall open to every address on one is a store's.
const DATA_STORE_PORTS: &[u64] = &[
    445, 1433, 1521, 2049, 2379, 3306, 5432, 5439, 5984, 6379, 6380, 7000, 7001, 7474, 7687, 8086,
    8123, 9000, 9042, 9092, 9200, 9300, 9440, 11211, 27017, 27018, 27019,
];

/// The keys a rule reads its ports from.
const PORT_KEYS: &[&str] = &[
    "fromport",
    "toport",
    "port",
    "ports",
    "destinationportrange",
    "destinationportranges",
    "portrange",
    "targetport",
    "containerport",
];

/// `numbersIn`: the numbers a value holds - "5432", "[5432, 6379]", "3000-3399".
pub fn numbers_in(value: &str) -> Vec<u64> {
    let mut numbers = Vec::new();
    let mut current = String::new();
    for character in value.chars().chain(std::iter::once(' ')) {
        if character.is_ascii_digit() {
            if current.len() < 12 {
                current.push(character);
            }
            continue;
        }
        if !current.is_empty() {
            numbers.push(current.parse().unwrap_or(0));
            current.clear();
        }
    }
    numbers
}

/// `isStorePortOpen`: whether the ports of a firewall rule are a store's - one of
/// `DATA_STORE_PORTS`, a range around one, or every port. No port in sight is false: a rule open
/// to the world on a port the hunk does not show is most often a web server's.
pub fn is_store_port_open(settings: &[InfrastructureSetting]) -> bool {
    let mut ports: Vec<u64> = Vec::new();
    for setting in settings {
        if !PORT_KEYS.contains(&setting.normalized_key.as_str()) {
            continue;
        }
        if matches!(setting.value.as_str(), "*" | "-1" | "all") {
            return true;
        }
        ports.extend(numbers_in(&setting.value));
    }
    let (Some(low), Some(high)) = (ports.iter().min().copied(), ports.iter().max().copied()) else {
        return false;
    };
    if low == 0 && high >= 65535 {
        return true;
    }
    DATA_STORE_PORTS
        .iter()
        .any(|port| *port >= low && *port <= high)
}

/// `isEgress`: whether a firewall rule lets traffic out, not in.
fn is_egress(context: &SettingContext<'_>) -> bool {
    context
        .blocks
        .iter()
        .any(|block| block == "egress" || block == "securitygroupegress")
        || context.siblings.iter().any(|setting| {
            (setting.normalized_key == "type" && setting.value == "egress")
                || (setting.normalized_key == "direction"
                    && (setting.value == "outbound" || setting.value == "egress"))
        })
}

/// The resources that are a store's own firewall: open on any port, the store is open.
const STORE_FIREWALL_TYPE_PARTS: &[&str] = &[
    "sql_firewall_rule",
    "sql_server_firewall_rule",
    "mssql_firewall_rule",
    "postgresql_firewall_rule",
    "postgresql_flexible_server_firewall_rule",
    "mysql_firewall_rule",
    "mysql_flexible_server_firewall_rule",
    "mariadb_firewall_rule",
    "redis_firewall_rule",
    "cosmosdb",
    "sql_database_instance",
    "microsoft.sql/servers/firewallrules",
    "microsoft.dbforpostgresql",
    "microsoft.dbformysql",
];

fn is_store_firewall(context: &SettingContext<'_>) -> bool {
    let resource_type = context.resource_type.to_lowercase();
    STORE_FIREWALL_TYPE_PARTS
        .iter()
        .any(|part| resource_type.contains(part))
}

/// `isInternalLoadBalancer`: a Kubernetes Service's annotation that keeps its load balancer
/// inside the network.
fn is_internal_load_balancer(setting: &InfrastructureSetting) -> bool {
    setting.normalized_key.contains("loadbalancer")
        && ((setting.normalized_key.ends_with("internal") && is_true(&setting.value))
            || setting.value == "internal")
}

/// `isUnconditionalAllow`: a policy whose statement allows, with no condition that narrows it.
fn is_unconditional_allow(context: &SettingContext<'_>) -> bool {
    let allows = context
        .hunk_settings
        .iter()
        .any(|setting| setting.normalized_key == "effect" && setting.value == "allow");
    let is_conditioned = context.blocks.iter().any(|block| block == "condition")
        || context
            .hunk_settings
            .iter()
            .any(|setting| setting.normalized_key == "condition");
    allows && !is_conditioned
}

/// `isNoStorePolicy`: the policies of what is no store - a queue's, a topic's.
fn is_no_store_policy(context: &SettingContext<'_>) -> bool {
    let resource_type = context.resource_type.to_lowercase();
    ["sqs", "sns", "queue", "topic", "lambda"]
        .iter()
        .any(|part| resource_type.contains(part))
}

fn is_open_to_every_address(value: &str) -> bool {
    value.contains("0.0.0.0/0")
        || value.contains("::/0")
        || matches!(value, "*" | "internet" | "any")
}

fn is_true(value: &str) -> bool {
    matches!(value, "true" | "yes" | "on")
}

fn is_false(value: &str) -> bool {
    matches!(value, "false" | "no" | "off")
}

/// `wholeNumberOf`: a whole number of a value, or none.
fn whole_number_of(value: &str) -> Option<u64> {
    if value.is_empty()
        || JsString::from(value).as_js().len() > 6
        || !value.chars().all(|character| character.is_ascii_digit())
    {
        return None;
    }
    value.parse().ok()
}

/// The TLS versions older than 1.2, as each cloud writes them, and 1.2 in their style.
fn weak_tls_fix(value: &str) -> Option<&'static str> {
    Some(match value {
        "tls1_0" | "tls1_1" => "TLS1_2",
        "tls10" | "tls11" => "Tls12",
        "tls1.0" | "tls1.1" => "TLS1.2",
        "tlsv1" | "tlsv1.0" | "tlsv1.1" => "TLSv1.2",
        "tlsv1_0" | "tlsv1_1" => "TLSv1_2",
        "1.0" | "1.1" => "1.2",
        "tls_1_0" | "tls_1_1" => "TLS_1_2",
        "policy-min-tls-1-0-2019-07" => "Policy-Min-TLS-1-2-2019-07",
        _ => return None,
    })
}

/// The value that fixes a rule's setting, written as the line writes its value.
#[derive(Debug, Clone, Copy)]
enum SafeValue {
    /// `setTo(safe)`.
    SetTo(&'static str),
    /// `setToLike(lower, capitalized)`: in the case the line writes it.
    SetToLike(&'static str, &'static str),
    /// The weak TLS version's 1.2.
    WeakTls,
}

/// `asWritten`: a value written the way the line writes its own - quotes kept, a boolean's case
/// kept.
fn as_written(raw_value: &str, safe: &str) -> String {
    let raw = trim_raw_value(raw_value);
    if raw.starts_with('"') {
        return format!("\"{safe}\"");
    }
    if raw.starts_with('\'') {
        return format!("'{safe}'");
    }
    if raw == "True" || raw == "False" {
        return match safe {
            "true" => "True".to_string(),
            "false" => "False".to_string(),
            _ => safe.to_string(),
        };
    }
    safe.to_string()
}

impl SafeValue {
    fn value_for(self, raw_value: &str) -> Option<String> {
        match self {
            Self::SetTo(safe) => Some(as_written(raw_value, safe)),
            Self::SetToLike(lower, capitalized) => {
                let raw = trim_raw_value(raw_value);
                let units = JsString::from(raw.as_str());
                let first = if raw.starts_with('"') || raw.starts_with('\'') {
                    units.as_js().at(1)
                } else {
                    units.as_js().at(0)
                };
                let is_capitalized = matches!(first, Some(0x41..=0x5a));
                Some(as_written(
                    raw_value,
                    if is_capitalized { capitalized } else { lower },
                ))
            }
            Self::WeakTls => {
                weak_tls_fix(&normalize_value(raw_value)).map(|fixed| as_written(raw_value, fixed))
            }
        }
    }
}

/// One rule (`InfrastructureRule`): the keys it reads, the blocks the key must sit in when it
/// must, whether a value fails the check, and the value that fixes it.
#[derive(Debug)]
pub struct InfrastructureRule {
    pub check_id: &'static str,
    pub keys: &'static [&'static str],
    pub in_blocks: Option<&'static [&'static str]>,
    fails: fn(&str, &SettingContext<'_>) -> bool,
    safe_value: Option<SafeValue>,
    /// What the setting does, said of "the store".
    pub does: &'static str,
    /// How to fix it, in a sentence.
    pub fix: &'static str,
}

/// `INFRASTRUCTURE_RULES`, in Node's order: the first a line fails says it.
pub static INFRASTRUCTURE_RULES: &[InfrastructureRule] = &[
    // Exposure.
    InfrastructureRule {
        check_id: "public-read",
        keys: &["acl", "cannedacl"],
        in_blocks: None,
        fails: |value, _| value == "public-read" || value == "authenticated-read",
        safe_value: Some(SafeValue::SetTo("private")),
        does: "makes the store readable by anyone on the internet",
        fix: "Set it to private, and share what must be public through a CDN or signed links.",
    },
    InfrastructureRule {
        check_id: "public-write",
        keys: &["acl", "cannedacl"],
        in_blocks: None,
        fails: |value, _| value == "public-read-write",
        safe_value: Some(SafeValue::SetTo("private")),
        does: "lets anyone on the internet change what the store holds",
        fix: "Set it to private: no store should take writes from anyone.",
    },
    InfrastructureRule {
        check_id: "public-read",
        keys: &["accesscontrol"],
        in_blocks: None,
        fails: |value, _| value == "publicread" || value == "authenticatedread",
        safe_value: Some(SafeValue::SetToLike("private", "Private")),
        does: "makes the store readable by anyone on the internet",
        fix: "Set it to Private, and share what must be public through a CDN or signed links.",
    },
    InfrastructureRule {
        check_id: "public-write",
        keys: &["accesscontrol"],
        in_blocks: None,
        fails: |value, _| value == "publicreadwrite",
        safe_value: Some(SafeValue::SetToLike("private", "Private")),
        does: "lets anyone on the internet change what the store holds",
        fix: "Set it to Private: no store should take writes from anyone.",
    },
    InfrastructureRule {
        check_id: "public-read",
        keys: &["predefinedacl", "predefineddefaultobjectacl"],
        in_blocks: None,
        fails: |value, _| value == "publicread",
        safe_value: Some(SafeValue::SetTo("private")),
        does: "makes the store readable by anyone on the internet",
        fix: "Set it to private, and grant read to the identities that need it.",
    },
    InfrastructureRule {
        check_id: "public-write",
        keys: &["predefinedacl", "predefineddefaultobjectacl"],
        in_blocks: None,
        fails: |value, _| value == "publicreadwrite",
        safe_value: Some(SafeValue::SetTo("private")),
        does: "lets anyone on the internet change what the store holds",
        fix: "Set it to private: no store should take writes from anyone.",
    },
    InfrastructureRule {
        check_id: "public-read",
        keys: &["member", "members", "entity", "specialgroup"],
        in_blocks: None,
        fails: |value, _| value.contains("allusers") || value.contains("allauthenticatedusers"),
        safe_value: None,
        does: "grants the store's access to everyone on the internet",
        fix: "Grant the role to the identities that need it, never to allUsers or allAuthenticatedUsers.",
    },
    InfrastructureRule {
        check_id: "public-read",
        keys: &["containeraccesstype", "publicaccess"],
        in_blocks: None,
        fails: |value, _| value == "blob" || value == "container",
        safe_value: Some(SafeValue::SetToLike("private", "None")),
        does: "makes the store's blobs readable by anyone on the internet",
        fix: "Set it to private (None in Bicep), and share what must be public through a CDN or SAS links.",
    },
    InfrastructureRule {
        check_id: "public-read",
        keys: &["publicreadaccess"],
        in_blocks: None,
        fails: |value, _| is_true(value),
        safe_value: Some(SafeValue::SetTo("false")),
        does: "makes the store readable by anyone on the internet",
        fix: "Leave public read access off, and share what must be public through a CDN.",
    },
    InfrastructureRule {
        check_id: "public-read",
        keys: &["principal", "aws", "identifiers"],
        in_blocks: None,
        fails: |value, context| {
            let is_everyone = value == "*" || value == "[\"*\"]" || value == "['*']";
            is_everyone && is_unconditional_allow(context) && !is_no_store_policy(context)
        },
        safe_value: None,
        does: "gives everyone on the internet access to the store through its policy",
        fix: "Name the identities the policy is for, or add a condition that holds it to your own network.",
    },
    InfrastructureRule {
        check_id: "public-access-not-blocked",
        keys: &[
            "blockpublicacls",
            "blockpublicpolicy",
            "ignorepublicacls",
            "restrictpublicbuckets",
        ],
        in_blocks: None,
        fails: |value, _| is_false(value),
        safe_value: Some(SafeValue::SetTo("true")),
        does: "turns off a block on making the store public",
        fix: "Keep all four public access blocks on, unless the store is meant to be public.",
    },
    InfrastructureRule {
        check_id: "public-access-not-blocked",
        keys: &["allowblobpublicaccess", "allownesteditemstobepublic"],
        in_blocks: None,
        fails: |value, _| is_true(value),
        safe_value: Some(SafeValue::SetTo("false")),
        does: "lets the store's containers be made public",
        fix: "Turn it off, so no container of the account can be made public.",
    },
    InfrastructureRule {
        check_id: "public-access-not-blocked",
        keys: &["publicaccessprevention"],
        in_blocks: None,
        fails: |value, _| value == "inherited" || value == "unspecified",
        safe_value: Some(SafeValue::SetTo("enforced")),
        does: "lets the store be made public",
        fix: "Set it to enforced, so nothing in the bucket can be made public.",
    },
    InfrastructureRule {
        check_id: "internet-reachable",
        keys: &["publiclyaccessible"],
        in_blocks: None,
        fails: |value, _| is_true(value),
        safe_value: Some(SafeValue::SetTo("false")),
        does: "makes the database accept connections from the internet",
        fix: "Turn it off, and reach the database from inside its network.",
    },
    InfrastructureRule {
        check_id: "internet-reachable",
        keys: &["publicnetworkaccessenabled"],
        in_blocks: None,
        fails: |value, _| is_true(value),
        safe_value: Some(SafeValue::SetTo("false")),
        does: "makes the store accept connections from the internet",
        fix: "Turn public network access off, and reach the store through a private endpoint.",
    },
    InfrastructureRule {
        check_id: "internet-reachable",
        keys: &["publicnetworkaccess"],
        in_blocks: None,
        fails: |value, _| value == "enabled",
        safe_value: Some(SafeValue::SetToLike("disabled", "Disabled")),
        does: "makes the store accept connections from the internet",
        fix: "Set public network access to Disabled, and reach the store through a private endpoint.",
    },
    InfrastructureRule {
        check_id: "internet-reachable",
        keys: &["type"],
        in_blocks: None,
        fails: |value, context| {
            value == "loadbalancer"
                && context.resource_type == "service"
                && is_store_port_open(context.hunk_settings)
                && !context.hunk_settings.iter().any(is_internal_load_balancer)
        },
        safe_value: Some(SafeValue::SetTo("ClusterIP")),
        does: "puts the database behind a load balancer the internet can reach",
        fix: "Keep the database's Service a ClusterIP, or make its load balancer internal.",
    },
    InfrastructureRule {
        check_id: "open-to-all-addresses",
        keys: &[
            "cidrblocks",
            "ipv6cidrblocks",
            "cidripv4",
            "cidripv6",
            "cidrip",
            "sourceranges",
            "sourceaddressprefix",
            "sourceaddressprefixes",
            "loadbalancersourceranges",
            "allowedipranges",
        ],
        in_blocks: None,
        fails: |value, context| {
            if !is_open_to_every_address(value) || is_egress(context) {
                return false;
            }
            is_store_firewall(context) || is_store_port_open(context.siblings)
        },
        safe_value: None,
        does: "opens the store's firewall to every address on the internet",
        fix: "Allow only the addresses that need it: the store's own network, or a VPN's.",
    },
    InfrastructureRule {
        check_id: "open-to-all-addresses",
        keys: &["value"],
        in_blocks: Some(&["authorizednetworks"]),
        fails: |value, _| is_open_to_every_address(value),
        safe_value: None,
        does: "lets every address on the internet connect to the database",
        fix: "Authorize only the networks that need it.",
    },
    InfrastructureRule {
        check_id: "open-to-all-addresses",
        keys: &["endipaddress"],
        in_blocks: None,
        fails: |value, context| {
            value == "255.255.255.255"
                && context.siblings.iter().any(|setting| {
                    setting.normalized_key == "startipaddress" && setting.value == "0.0.0.0"
                })
        },
        safe_value: None,
        does: "opens the store's firewall to every address on the internet",
        fix: "Allow only the addresses that need it: the store's own network, or a VPN's.",
    },
    InfrastructureRule {
        check_id: "snapshot-public",
        keys: &["sharedaccounts"],
        in_blocks: None,
        fails: |value, _| value == "all" || value.contains("\"all\"") || value.contains("'all'"),
        safe_value: None,
        does: "lets anyone restore a snapshot of the store",
        fix: "Share the snapshot with no one, or with the accounts that need it, by their id.",
    },
    InfrastructureRule {
        check_id: "snapshot-shared-externally",
        keys: &["sharedaccounts"],
        in_blocks: None,
        fails: |value, _| {
            !value.contains("all") && numbers_in(value).iter().any(|number| *number >= 100_000)
        },
        safe_value: None,
        does: "shares a snapshot of the store with other accounts",
        fix: "Share the snapshot only with accounts of your own organization.",
    },
    // Encryption.
    InfrastructureRule {
        check_id: "not-encrypted-at-rest",
        keys: &[
            "storageencrypted",
            "encrypted",
            "atrestencryptionenabled",
            "transparentdataencryptionenabled",
        ],
        in_blocks: None,
        fails: |value, _| is_false(value),
        safe_value: Some(SafeValue::SetTo("true")),
        does: "turns off the store's encryption at rest",
        fix: "Turn encryption at rest on.",
    },
    InfrastructureRule {
        check_id: "not-encrypted-at-rest",
        keys: &["encryption"],
        in_blocks: None,
        fails: |value, _| value.ends_with("unencrypted"),
        safe_value: None,
        does: "leaves the store unencrypted",
        fix: "Encrypt the store: with its cloud's managed key, or one of your own.",
    },
    InfrastructureRule {
        check_id: "not-encrypted-at-rest",
        keys: &["enabled"],
        in_blocks: Some(&["encryptatrest", "encryptionatrestoptions"]),
        fails: |value, _| is_false(value),
        safe_value: Some(SafeValue::SetTo("true")),
        does: "turns off the store's encryption at rest",
        fix: "Turn encryption at rest on.",
    },
    InfrastructureRule {
        check_id: "encryption-in-transit-not-enforced",
        keys: &[
            "enablehttpstrafficonly",
            "httpstrafficonlyenabled",
            "supportshttpstrafficonly",
            "sslenforcementenabled",
            "transitencryptionenabled",
            "requiressl",
            "enforcehttps",
        ],
        in_blocks: None,
        fails: |value, _| is_false(value),
        safe_value: Some(SafeValue::SetTo("true")),
        does: "lets clients reach the store without encryption",
        fix: "Require encrypted connections.",
    },
    InfrastructureRule {
        check_id: "encryption-in-transit-not-enforced",
        keys: &["enablenonsslport", "nonsslportenabled"],
        in_blocks: None,
        fails: |value, _| is_true(value),
        safe_value: Some(SafeValue::SetTo("false")),
        does: "opens a port of the store that takes unencrypted connections",
        fix: "Keep the non-TLS port closed.",
    },
    InfrastructureRule {
        check_id: "encryption-in-transit-not-enforced",
        keys: &["sslenforcement"],
        in_blocks: None,
        fails: |value, _| value == "disabled",
        safe_value: Some(SafeValue::SetToLike("enabled", "Enabled")),
        does: "lets clients reach the store without encryption",
        fix: "Set SSL enforcement to Enabled.",
    },
    InfrastructureRule {
        check_id: "encryption-in-transit-not-enforced",
        keys: &["sslmode"],
        in_blocks: None,
        fails: |value, _| value == "allow_unencrypted_and_encrypted",
        safe_value: Some(SafeValue::SetTo("ENCRYPTED_ONLY")),
        does: "lets clients reach the store without encryption",
        fix: "Set the SSL mode to ENCRYPTED_ONLY.",
    },
    InfrastructureRule {
        check_id: "weak-tls",
        keys: &[
            "mintlsversion",
            "minimumtlsversion",
            "minimaltlsversion",
            "tlssecuritypolicy",
            "sslminimaltlsversionenforced",
        ],
        in_blocks: None,
        fails: |value, _| weak_tls_fix(value).is_some(),
        safe_value: Some(SafeValue::WeakTls),
        does: "makes the store accept TLS older than 1.2",
        fix: "Accept TLS 1.2 or newer only.",
    },
    // Recovery.
    InfrastructureRule {
        check_id: "no-backups",
        keys: &[
            "backupretentionperiod",
            "backupretentiondays",
            "automatedsnapshotretentionperiod",
            "snapshotretentionlimit",
        ],
        in_blocks: None,
        fails: |value, _| whole_number_of(value).is_some_and(|days| days < 7),
        safe_value: Some(SafeValue::SetTo("7")),
        does: "keeps the store's backups for less than 7 days",
        fix: "Keep backups for at least 7 days.",
    },
    InfrastructureRule {
        check_id: "no-backups",
        keys: &["enabled"],
        in_blocks: Some(&["backupconfiguration"]),
        fails: |value, _| is_false(value),
        safe_value: Some(SafeValue::SetTo("true")),
        does: "turns off the store's backups",
        fix: "Turn backups on.",
    },
    InfrastructureRule {
        check_id: "no-point-in-time-recovery",
        keys: &["enabled"],
        in_blocks: Some(&["pointintimerecovery"]),
        fails: |value, _| is_false(value),
        safe_value: Some(SafeValue::SetTo("true")),
        does: "turns off the store's point-in-time recovery",
        fix: "Turn point-in-time recovery on.",
    },
    InfrastructureRule {
        check_id: "no-point-in-time-recovery",
        keys: &["pointintimerecoveryenabled"],
        in_blocks: None,
        fails: |value, _| is_false(value),
        safe_value: Some(SafeValue::SetTo("true")),
        does: "turns off the store's point-in-time recovery",
        fix: "Turn point-in-time recovery on.",
    },
    InfrastructureRule {
        check_id: "deletion-protection-off",
        keys: &["deletionprotection", "deletionprotectionenabled"],
        in_blocks: None,
        fails: |value, _| is_false(value),
        safe_value: Some(SafeValue::SetTo("true")),
        does: "lets the store be deleted in one step",
        fix: "Turn deletion protection on.",
    },
    InfrastructureRule {
        check_id: "deleted-data-not-recoverable",
        keys: &["enabled"],
        in_blocks: Some(&["versioning"]),
        fails: |value, _| is_false(value),
        safe_value: Some(SafeValue::SetTo("true")),
        does: "turns off the store's versioning",
        fix: "Keep versioning on, so a deleted or overwritten object can be brought back.",
    },
    InfrastructureRule {
        check_id: "deleted-data-not-recoverable",
        keys: &["status"],
        in_blocks: Some(&["versioningconfiguration"]),
        fails: |value, _| value == "suspended" || value == "disabled",
        safe_value: Some(SafeValue::SetToLike("enabled", "Enabled")),
        does: "turns off the store's versioning",
        fix: "Keep versioning Enabled, so a deleted or overwritten object can be brought back.",
    },
    InfrastructureRule {
        check_id: "deleted-data-not-recoverable",
        keys: &["versioningenabled", "isversioningenabled"],
        in_blocks: None,
        fails: |value, _| is_false(value),
        safe_value: Some(SafeValue::SetTo("true")),
        does: "turns off the store's versioning",
        fix: "Keep versioning on, so a deleted or overwritten blob can be brought back.",
    },
    // Visibility.
    InfrastructureRule {
        check_id: "access-not-logged",
        keys: &["enablelogging", "islogging"],
        in_blocks: None,
        fails: |value, _| is_false(value),
        safe_value: Some(SafeValue::SetTo("true")),
        does: "turns off the log of who reads the store",
        fix: "Keep access logging on.",
    },
    // Access.
    InfrastructureRule {
        check_id: "shared-key-access",
        keys: &["sharedaccesskeyenabled", "allowsharedkeyaccess"],
        in_blocks: None,
        fails: |value, _| is_true(value),
        safe_value: Some(SafeValue::SetTo("false")),
        does: "lets anyone with the account key read everything in the store",
        fix: "Turn shared key access off, and grant access to identities.",
    },
    InfrastructureRule {
        check_id: "object-acls-enabled",
        keys: &["objectownership"],
        in_blocks: None,
        fails: |value, _| value == "objectwriter" || value == "bucketownerpreferred",
        safe_value: Some(SafeValue::SetTo("BucketOwnerEnforced")),
        does: "lets each object of the store carry access rules of its own",
        fix: "Set object ownership to BucketOwnerEnforced, so the bucket's policy alone decides who reads it.",
    },
];

/// The keys that name a resource in the diff: its bucket's, its instance's, its account's.
const NAME_KEYS: &[&str] = &[
    "bucket",
    "bucketname",
    "name",
    "identifier",
    "dbinstanceidentifier",
    "clusteridentifier",
    "dbclusteridentifier",
    "storageaccountname",
    "accountname",
    "servername",
    "tablename",
    "domainname",
    "instancename",
    "cachename",
];

/// The names a resource's own label is too common to find a store by.
const COMMON_LABELS: &[&str] = &[
    "this",
    "main",
    "default",
    "primary",
    "secondary",
    "bucket",
    "db",
    "database",
    "example",
    "test",
    "store",
    "storage",
    "data",
    "logs",
    "backup",
    "backups",
    "resource",
];

/// `isLiteralName`: a literal name - no interpolation or reference in it.
fn is_literal_name(value: &str) -> bool {
    let length = JsString::from(value).as_js().len();
    length > 0
        && length <= 200
        && !value.contains("${")
        && !value.contains("{{")
        && !value.contains('(')
        && !value.contains(' ')
        && !value.starts_with("var.")
        && !value.starts_with("local.")
        && !value.starts_with('!')
        && !value.starts_with('[')
}

/// `isQuoted`: whether a setting's value is written as a string, in quotes.
fn is_quoted(raw_value: &str) -> bool {
    trim_raw_value(raw_value).starts_with(['"', '\'', '`'])
}

/// `readReference`: a reference to another resource of the file - aws_s3_bucket.assets.id.
fn read_reference(value: &str) -> Option<(String, String)> {
    let parts: Vec<&str> = value.split('.').collect();
    if parts.len() < 2 || parts.len() > 4 || !parts[0].contains('_') {
        return None;
    }
    Some((parts[0].to_string(), parts[1].to_string()))
}

/// The names each resource is known by, in the order they were read.
type NamesByResource = Vec<(String, Vec<String>)>;

fn names_of_resource<'a>(names: &'a NamesByResource, resource: &str) -> &'a [String] {
    names
        .iter()
        .find(|(known, _)| known == resource)
        .map_or(&[], |(_, names)| names.as_slice())
}

/// `findInfrastructureLeaks`: the candidates of one file of infrastructure code - what its added
/// lines set that fails one of a store's checks.
pub fn find_infrastructure_leaks(path: &str, lines: &[PatchLine]) -> Vec<SensitiveDataCandidate> {
    let Some(kind) = infrastructure_kind(path, lines) else {
        return Vec::new();
    };
    let new_lines = read_new_lines(lines);
    let is_yaml = YAML_EXTENSIONS.contains(&extension_of(path).as_str());
    let contexts = if is_yaml {
        read_yaml_contexts(&new_lines)
    } else {
        read_brace_contexts(&new_lines)
    };
    let settings: Vec<Option<InfrastructureSetting>> = new_lines
        .iter()
        .map(|line| read_setting(&line.text))
        .collect();
    // The settings of each block and of each hunk, and the names of each resource.
    let mut settings_by_block: HashMap<String, Vec<InfrastructureSetting>> = HashMap::new();
    let mut settings_by_hunk: HashMap<usize, Vec<InfrastructureSetting>> = HashMap::new();
    let mut names_by_resource: NamesByResource = Vec::new();
    for (index, line) in new_lines.iter().enumerate() {
        let (Some(setting), Some(context)) = (&settings[index], contexts.get(index)) else {
            continue;
        };
        settings_by_block
            .entry(format!("{}\u{0}{}", line.hunk, context.block_key))
            .or_default()
            .push(setting.clone());
        settings_by_hunk
            .entry(line.hunk)
            .or_default()
            .push(setting.clone());
        // A name the resource is known by: a literal - quoted, in every language but YAML,
        // whose strings need no quotes. Unquoted in Terraform it is a reference, read below.
        if !context.resource_type.is_empty()
            && NAME_KEYS.contains(&setting.normalized_key.as_str())
            && is_literal_name(&setting.value)
            && (is_yaml || is_quoted(&setting.raw_value))
        {
            let resource = format!("{}.{}", context.resource_type, context.resource_label);
            let at = match names_by_resource
                .iter()
                .position(|(known, _)| *known == resource)
            {
                Some(at) => at,
                None => {
                    names_by_resource.push((resource, Vec::new()));
                    names_by_resource.len() - 1
                }
            };
            let names = &mut names_by_resource[at].1;
            if !names.contains(&setting.value) {
                names.push(setting.value.clone());
            }
        }
    }
    let mut candidates = Vec::new();
    for (index, line) in new_lines.iter().enumerate() {
        let Some(setting) = &settings[index] else {
            continue;
        };
        if line.kind != PatchLineKind::Added || is_marked_not_sensitive(&new_lines, index) {
            continue;
        }
        let Some(line_context) = contexts.get(index) else {
            continue;
        };
        let context = SettingContext {
            blocks: &line_context.blocks,
            resource_type: &line_context.resource_type,
            resource_label: &line_context.resource_label,
            siblings: settings_by_block
                .get(&format!("{}\u{0}{}", line.hunk, line_context.block_key))
                .map_or(&[], Vec::as_slice),
            hunk_settings: settings_by_hunk.get(&line.hunk).map_or(&[], Vec::as_slice),
        };
        let failed = INFRASTRUCTURE_RULES.iter().find(|rule| {
            rule.keys.contains(&setting.normalized_key.as_str())
                && rule.in_blocks.is_none_or(|in_blocks| {
                    context
                        .blocks
                        .iter()
                        .any(|block| in_blocks.contains(&block.as_str()))
                })
                && (rule.fails)(&setting.value, &context)
        });
        // One point a line: the first rule it fails says it.
        if let Some(rule) = failed {
            candidates.push(to_candidate(
                path,
                kind,
                line,
                setting,
                &context,
                rule,
                &names_by_resource,
            ));
        }
    }
    candidates
}

/// `namesOf`: the names a resource is known by in the diff - literal names first, then its label.
fn names_of(context: &SettingContext<'_>, names_by_resource: &NamesByResource) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let add = |names: &mut Vec<String>, name: &str| {
        let lower = name.to_lowercase();
        if !lower.is_empty() && !names.contains(&lower) {
            names.push(lower);
        }
    };
    for name in names_of_resource(
        names_by_resource,
        &format!("{}.{}", context.resource_type, context.resource_label),
    ) {
        add(&mut names, name);
    }
    // A resource that names another by reference is about that one: its bucket.
    for sibling in context.siblings {
        if !NAME_KEYS.contains(&sibling.normalized_key.as_str()) {
            continue;
        }
        let Some((reference_type, reference_label)) = read_reference(&sibling.value) else {
            continue;
        };
        for name in names_of_resource(
            names_by_resource,
            &format!("{reference_type}.{reference_label}"),
        ) {
            add(&mut names, name);
        }
        if names.is_empty() && !COMMON_LABELS.contains(&reference_label.as_str()) {
            add(&mut names, &reference_label);
        }
    }
    if names.is_empty()
        && !context.resource_label.is_empty()
        && !COMMON_LABELS.contains(&context.resource_label.to_lowercase().as_str())
    {
        add(&mut names, context.resource_label);
    }
    names.truncate(10);
    names
}

fn to_candidate(
    path: &str,
    kind: InfrastructureCodeKind,
    line: &PatchLine,
    setting: &InfrastructureSetting,
    context: &SettingContext<'_>,
    rule: &InfrastructureRule,
    names_by_resource: &NamesByResource,
) -> SensitiveDataCandidate {
    let limit = SENSITIVE_DATA_LIMITS.max_subject_length;
    let resource = if !context.resource_type.is_empty() && !context.resource_label.is_empty() {
        format!("{}.{}", context.resource_type, context.resource_label)
    } else {
        context.resource_type.to_string()
    };
    let resource = utf16_prefix(&resource, limit).to_string();
    let subject = utf16_prefix(&setting.key, limit).to_string();
    let raw = trim_raw_value(&setting.raw_value);
    let shown_value = utf16_prefix(&raw, limit).to_string();
    let safe = rule
        .safe_value
        .and_then(|safe| safe.value_for(&setting.raw_value));
    let replacement = safe.filter(|_| !raw.is_empty()).map(|safe| {
        let text = JsString::from(line.text.as_str());
        let text = text.as_js();
        let raw_length = JsString::from(raw.as_str()).as_js().len();
        format!(
            "{}{safe}{}",
            text.slice_to(setting.value_start),
            text.slice_from(setting.value_start + raw_length)
        )
    });
    let on = if resource.is_empty() {
        String::new()
    } else {
        format!(" on `{resource}`")
    };
    SensitiveDataCandidate {
        line: line.new_line,
        line_text: line.text.clone(),
        text: format!(
            "Sets `{subject}` to `{shown_value}`{on} in {}, which {}.",
            kind.name(),
            rule.does
        ),
        subject,
        where_: (!resource.is_empty()).then_some(resource),
        value: Some(shown_value),
        // Until the project's store is known: as sensitive as most stores are.
        sensitivity: Sensitivity::Confidential,
        is_blocking: PUBLIC_STORE_CHECK_IDS.contains(&rule.check_id),
        is_store_known: Some(false),
        fix: rule.fix.to_string(),
        suggestion: replacement
            .filter(|replacement| *replacement != line.text)
            .map(|replacement| ProductionReviewLeakSuggestionJson {
                start_line: line.new_line,
                end_line: line.new_line,
                original: vec![line.text.clone()],
                replacement: vec![replacement],
                is_by_ai: false,
            }),
        resource_type: Some(context.resource_type.to_string()),
        resource_names: Some(names_of(context, names_by_resource)),
        ..SensitiveDataCandidate::new(SensitiveDataLeakKind::Infrastructure, rule.check_id, path)
    }
}

#[cfg(test)]
mod tests {
    use ou_ai::production_review::sensitive_report::INFRASTRUCTURE_LEAK_CHECK_IDS;

    use super::super::patch::read_patch_lines;
    use super::*;
    use crate::data_security::checks::check_of;

    fn patch_of(lines: &[&str]) -> String {
        let mut patch = vec![format!("@@ -0,0 +1,{} @@", lines.len())];
        patch.extend(lines.iter().map(|line| format!("+{line}")));
        patch.join("\n")
    }

    fn leaks_in(path: &str, lines: &[&str]) -> Vec<SensitiveDataCandidate> {
        find_infrastructure_leaks(path, &read_patch_lines(Some(&patch_of(lines))))
    }

    fn checks_in(path: &str, lines: &[&str]) -> Vec<String> {
        leaks_in(path, lines)
            .into_iter()
            .map(|leak| leak.check_id)
            .collect()
    }

    const BUCKET: &[&str] = &[
        "resource \"aws_s3_bucket\" \"exports\" {",
        "  bucket = \"acme-card-exports\"",
        "  acl    = \"public-read\"",
        "}",
    ];

    #[test]
    fn a_public_read_bucket_is_a_point_at_its_line_with_its_store_and_safe_value() {
        let leaks = leaks_in("infra/s3.tf", BUCKET);
        assert_eq!(leaks.len(), 1);
        let leak = &leaks[0];
        assert_eq!(leak.kind, SensitiveDataLeakKind::Infrastructure);
        assert_eq!(leak.check_id, "public-read");
        assert_eq!(leak.path, "infra/s3.tf");
        assert_eq!(leak.line, 3);
        assert_eq!(leak.subject, "acl");
        assert_eq!(leak.where_.as_deref(), Some("aws_s3_bucket.exports"));
        assert_eq!(leak.value.as_deref(), Some("\"public-read\""));
        assert_eq!(leak.sensitivity, Sensitivity::Confidential);
        assert!(leak.is_blocking);
        assert_eq!(leak.is_store_known, Some(false));
        assert_eq!(leak.resource_type.as_deref(), Some("aws_s3_bucket"));
        assert_eq!(
            leak.resource_names.as_deref(),
            Some(&["acme-card-exports".to_string()][..])
        );
        assert_eq!(
            leak.suggestion,
            Some(ProductionReviewLeakSuggestionJson {
                start_line: 3,
                end_line: 3,
                original: vec!["  acl    = \"public-read\"".to_string()],
                replacement: vec!["  acl    = \"private\"".to_string()],
                is_by_ai: false,
            })
        );
        assert_eq!(leak.text, "Sets `acl` to `\"public-read\"` on `aws_s3_bucket.exports` in Terraform, which makes the store readable by anyone on the internet.");
        assert!(!leak.fix.is_empty());
    }

    #[test]
    fn marked_private_shown_or_named_by_reference() {
        assert!(leaks_in(
            "infra/s3.tf",
            &[
                "resource \"aws_s3_bucket\" \"site\" {",
                "  bucket = \"acme-public-site\"",
                "  # oneuptime:not-sensitive: the public website's assets",
                "  acl    = \"public-read\"",
                "}",
            ]
        )
        .is_empty());
        assert!(leaks_in(
            "infra/s3.tf",
            &[
                "resource \"aws_s3_bucket\" \"exports\" {",
                "  bucket = \"acme-card-exports\"",
                "  acl    = \"private\"",
                "}",
            ]
        )
        .is_empty());
        assert!(find_infrastructure_leaks(
            "infra/s3.tf",
            &read_patch_lines(Some(
                "@@ -1,4 +1,4 @@\n resource \"aws_s3_bucket\" \"exports\" {\n-  bucket = \"acme-exports\"\n+  bucket = \"acme-card-exports\"\n   acl    = \"public-read\"\n }"
            ))
        )
        .is_empty());
        let leaks = leaks_in(
            "infra/s3.tf",
            &[
                "resource \"aws_s3_bucket\" \"exports\" {",
                "  bucket = \"acme-card-exports\"",
                "}",
                "",
                "resource \"aws_s3_bucket_acl\" \"exports\" {",
                "  bucket = aws_s3_bucket.exports.id",
                "  acl    = \"public-read\"",
                "}",
            ],
        );
        assert_eq!(leaks.len(), 1);
        assert_eq!(
            leaks[0].where_.as_deref(),
            Some("aws_s3_bucket_acl.exports")
        );
        assert_eq!(
            leaks[0].resource_names.as_deref(),
            Some(&["acme-card-exports".to_string()][..])
        );
    }

    #[test]
    fn each_check_a_file_can_show() {
        let cases: Vec<(&str, &str, Vec<&str>)> = vec![
            (
                "public-write",
                "infra/s3.tf",
                vec![
                    "resource \"aws_s3_bucket_acl\" \"uploads\" {",
                    "  acl = \"public-read-write\"",
                    "}",
                ],
            ),
            (
                "public-access-not-blocked",
                "infra/s3.tf",
                vec![
                    "resource \"aws_s3_bucket_public_access_block\" \"exports\" {",
                    "  block_public_acls       = false",
                    "}",
                ],
            ),
            (
                "public-read",
                "infra/gcs.tf",
                vec![
                    "resource \"google_storage_bucket_iam_member\" \"exports\" {",
                    "  role   = \"roles/storage.objectViewer\"",
                    "  member = \"allUsers\"",
                    "}",
                ],
            ),
            (
                "internet-reachable",
                "infra/rds.tf",
                vec![
                    "resource \"aws_db_instance\" \"orders\" {",
                    "  publicly_accessible = true",
                    "}",
                ],
            ),
            (
                "not-encrypted-at-rest",
                "infra/rds.tf",
                vec![
                    "resource \"aws_db_instance\" \"orders\" {",
                    "  storage_encrypted = false",
                    "}",
                ],
            ),
            (
                "no-backups",
                "infra/rds.tf",
                vec![
                    "resource \"aws_db_instance\" \"orders\" {",
                    "  backup_retention_period = 0",
                    "}",
                ],
            ),
            (
                "deletion-protection-off",
                "infra/rds.tf",
                vec![
                    "resource \"aws_db_instance\" \"orders\" {",
                    "  deletion_protection = false",
                    "}",
                ],
            ),
            (
                "snapshot-public",
                "infra/rds.tf",
                vec![
                    "resource \"aws_db_snapshot\" \"nightly\" {",
                    "  shared_accounts = [\"all\"]",
                    "}",
                ],
            ),
            (
                "access-not-logged",
                "infra/trail.tf",
                vec![
                    "resource \"aws_cloudtrail\" \"main\" {",
                    "  enable_logging = false",
                    "}",
                ],
            ),
            (
                "weak-tls",
                "infra/storage.tf",
                vec![
                    "resource \"azurerm_storage_account\" \"exports\" {",
                    "  min_tls_version = \"TLS1_0\"",
                    "}",
                ],
            ),
            (
                "encryption-in-transit-not-enforced",
                "infra/storage.tf",
                vec![
                    "resource \"azurerm_storage_account\" \"exports\" {",
                    "  https_traffic_only_enabled = false",
                    "}",
                ],
            ),
            (
                "public-access-not-blocked",
                "infra/storage.tf",
                vec![
                    "resource \"azurerm_storage_account\" \"exports\" {",
                    "  allow_nested_items_to_be_public = true",
                    "}",
                ],
            ),
            (
                "open-to-all-addresses",
                "infra/firewall.tf",
                vec![
                    "resource \"aws_security_group_rule\" \"postgres\" {",
                    "  type        = \"ingress\"",
                    "  from_port   = 5432",
                    "  to_port     = 5432",
                    "  cidr_blocks = [\"0.0.0.0/0\"]",
                    "}",
                ],
            ),
        ];
        for (check_id, path, lines) in cases {
            assert_eq!(checks_in(path, &lines), vec![check_id], "{check_id}");
        }
        assert!(checks_in(
            "infra/firewall.tf",
            &[
                "resource \"aws_security_group_rule\" \"https\" {",
                "  type        = \"ingress\"",
                "  from_port   = 443",
                "  to_port     = 443",
                "  cidr_blocks = [\"0.0.0.0/0\"]",
                "}",
            ]
        )
        .is_empty());
    }

    #[test]
    fn each_language_of_infrastructure() {
        assert_eq!(
            checks_in(
                "templates/orders.yaml",
                &[
                    "AWSTemplateFormatVersion: \"2010-09-09\"",
                    "Resources:",
                    "  OrdersDb:",
                    "    Type: AWS::RDS::DBInstance",
                    "    Properties:",
                    "      PubliclyAccessible: true",
                    "      StorageEncrypted: false",
                ]
            ),
            vec!["internet-reachable", "not-encrypted-at-rest"]
        );
        let service = |port: &str| {
            checks_in(
                "deploy/postgres-service.yaml",
                &[
                    "apiVersion: v1",
                    "kind: Service",
                    "metadata:",
                    "  name: postgres",
                    "spec:",
                    "  type: LoadBalancer",
                    "  ports:",
                    port,
                ],
            )
        };
        assert_eq!(service("    - port: 5432"), vec!["internet-reachable"]);
        assert!(service("    - port: 443").is_empty());
        assert_eq!(
            checks_in(
                "infra/storage.bicep",
                &[
                    "resource exports 'Microsoft.Storage/storageAccounts@2023-01-01' = {",
                    "  name: 'acmeexports'",
                    "  properties: {",
                    "    allowBlobPublicAccess: true",
                    "  }",
                    "}",
                ]
            ),
            vec!["public-access-not-blocked"]
        );
        assert_eq!(
            checks_in(
                "infra/index.ts",
                &[
                    "import * as aws from \"@pulumi/aws\";",
                    "",
                    "const exports = new aws.s3.Bucket(\"exports\", {",
                    "  acl: \"public-read\",",
                    "});",
                ]
            ),
            vec!["public-read"]
        );
        assert_eq!(
            checks_in(
                "lib/storage-stack.ts",
                &[
                    "import * as s3 from \"aws-cdk-lib/aws-s3\";",
                    "",
                    "new s3.Bucket(this, \"Exports\", {",
                    "  publicReadAccess: true,",
                    "});",
                ]
            ),
            vec!["public-read"]
        );
    }

    #[test]
    fn every_rules_check_is_the_catalogs_and_one_a_review_points_at() {
        for rule in INFRASTRUCTURE_RULES {
            assert!(check_of(rule.check_id).is_some(), "{}", rule.check_id);
            assert!(
                INFRASTRUCTURE_LEAK_CHECK_IDS.contains(&rule.check_id),
                "{}",
                rule.check_id
            );
        }
        let mut blocking = Vec::new();
        for lines in [
            [
                "resource \"aws_s3_bucket\" \"a\" {",
                "  acl = \"public-read\"",
                "}",
            ],
            [
                "resource \"aws_db_instance\" \"b\" {",
                "  storage_encrypted = false",
                "}",
            ],
            [
                "resource \"aws_db_instance\" \"c\" {",
                "  backup_retention_period = 0",
                "}",
            ],
        ] {
            for leak in leaks_in("infra/main.tf", &lines) {
                if leak.is_blocking {
                    blocking.push(leak.check_id);
                }
            }
        }
        assert!(blocking
            .iter()
            .all(|check_id| PUBLIC_STORE_CHECK_IDS.contains(&check_id.as_str())));
        assert!(blocking.iter().any(|check_id| check_id == "public-read"));
    }

    #[test]
    fn what_is_no_infrastructure_code() {
        for (path, lines) in [
            (
                ".github/workflows/ci.yaml",
                vec![
                    "on: push",
                    "jobs:",
                    "  build:",
                    "    runs-on: ubuntu-latest",
                ],
            ),
            ("config/app.json", vec!["{ \"acl\": \"public-read\" }"]),
            ("src/upload.ts", vec!["const acl = \"public-read\";"]),
        ] {
            assert_eq!(
                infrastructure_kind(path, &read_patch_lines(Some(&patch_of(&lines)))),
                None,
                "{path}"
            );
            assert!(leaks_in(path, &lines).is_empty(), "{path}");
        }
        for (path, kind) in [
            ("infra/main.tf", InfrastructureCodeKind::Terraform),
            ("infra/main.bicep", InfrastructureCodeKind::Bicep),
            ("Pulumi.prod.yaml", InfrastructureCodeKind::Pulumi),
        ] {
            assert_eq!(infrastructure_kind(path, &[]), Some(kind), "{path}");
        }
    }

    #[test]
    fn a_setting_as_a_line_writes_it() {
        for (line, key, value) in [
            ("  acl = \"public-read\"", "acl", "public-read"),
            ("  PubliclyAccessible: true", "publiclyaccessible", "true"),
            ("  publicReadAccess: true,", "publicreadaccess", "true"),
            (
                "    allowBlobPublicAccess: true",
                "allowblobpublicaccess",
                "true",
            ),
            (
                "  \"publicNetworkAccess\": \"Enabled\",",
                "publicnetworkaccess",
                "enabled",
            ),
        ] {
            let setting = read_setting(line);
            assert_eq!(
                setting
                    .as_ref()
                    .map(|setting| (setting.normalized_key.as_str(), setting.value.as_str())),
                Some((key, value)),
                "{line}"
            );
        }
        assert_eq!(read_setting("}"), None);
        assert_eq!(read_setting("resource \"aws_s3_bucket\" \"a\" {"), None);
        assert_eq!(read_setting("a == b"), None);
        assert_eq!(
            numbers_in("[5432, 6379] 3000-3399"),
            vec![5432, 6379, 3000, 3399]
        );
        assert_eq!(
            SafeValue::SetToLike("disabled", "Disabled").value_for("\"Enabled\","),
            Some("\"Disabled\"".to_string())
        );
        assert_eq!(
            SafeValue::SetTo("true").value_for("False"),
            Some("True".to_string())
        );
        assert_eq!(
            SafeValue::WeakTls.value_for("'tls1_0'"),
            Some("'TLS1_2'".to_string())
        );

        // Exercise remaining INFRASTRUCTURE_RULES checks across Terraform, Bicep, and K8s YAML
        let tf_lines = [
            "resource \"aws_s3_bucket\" \"open\" {",
            "  acl = \"public-read-write\"",
            "  access_control = \"PublicRead\"",
            "  access_control = \"PublicReadWrite\"",
            "  predefined_acl = \"publicRead\"",
            "  predefined_acl = \"publicReadWrite\"",
            "  member = \"allUsers\"",
            "  container_access_type = \"blob\"",
            "  public_read_access = true",
            "  public_access_prevention = \"inherited\"",
            "  public_network_access_enabled = true",
            "  shared_accounts = [\"all\"]",
            "  shared_accounts = [\"123456789012\"]",
            "  encryption = \"unencrypted\"",
            "  enable_non_ssl_port = true",
            "  ssl_enforcement = \"Disabled\"",
            "  ssl_mode = \"ALLOW_UNENCRYPTED_AND_ENCRYPTED\"",
            "  min_tls_version = \"TLS1_0\"",
            "  start_ip_address = \"0.0.0.0\"",
            "  end_ip_address = \"255.255.255.255\"",
            "  encrypt_at_rest {",
            "    enabled = false",
            "  }",
            "  authorized_networks {",
            "    value = \"0.0.0.0/0\"",
            "  }",
            "}",
            "resource \"aws_s3_bucket_policy\" \"allow_all\" {",
            "  effect = \"Allow\"",
            "  principal = \"*\"",
            "}",
            "resource \"aws_sqs_queue_policy\" \"queue_allow\" {",
            "  effect = \"Allow\"",
            "  principal = \"*\"",
            "}",
        ];
        let leaks = leaks_in("infra/storage.tf", &tf_lines);
        assert!(leaks.iter().any(|l| l.check_id == "public-read"));
        assert!(leaks.iter().any(|l| l.check_id == "public-write"));
        assert!(leaks
            .iter()
            .any(|l| l.check_id == "public-access-not-blocked"));
        assert!(leaks.iter().any(|l| l.check_id == "internet-reachable"));
        assert!(leaks.iter().any(|l| l.check_id == "open-to-all-addresses"));
        assert!(leaks.iter().any(|l| l.check_id == "snapshot-public"));
        assert!(leaks
            .iter()
            .any(|l| l.check_id == "snapshot-shared-externally"));
        assert!(leaks.iter().any(|l| l.check_id == "not-encrypted-at-rest"));
        assert!(leaks
            .iter()
            .any(|l| l.check_id == "encryption-in-transit-not-enforced"));
        assert!(leaks.iter().any(|l| l.check_id == "weak-tls"));
    }

    #[test]
    fn lines_the_author_wrote_are_read_in_line_with_them() {
        for line in [
            "{".repeat(5000),
            "\"".repeat(5000),
            format!("{} = \"public-read\"", "a".repeat(5000)),
        ] {
            crate::production_review::assert_in_line_with_input(
                &line[..10],
                &|count| {
                    let mut lines = vec!["resource \"aws_s3_bucket\" \"a\" {".to_string()];
                    lines.extend(std::iter::repeat_n(line.clone(), count));
                    lines
                },
                1000,
                &|lines| {
                    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
                    leaks_in("infra/main.tf", &lines);
                },
            );
        }
    }

    #[test]
    fn weak_tls_fix_matches_every_cloud_spelling_and_skips_safe_versions() {
        for (weak, fixed) in [
            ("tls1_0", "TLS1_2"),
            ("tls1_1", "TLS1_2"),
            ("tls10", "Tls12"),
            ("tls11", "Tls12"),
            ("tls1.0", "TLS1.2"),
            ("tls1.1", "TLS1.2"),
            ("tlsv1", "TLSv1.2"),
            ("tlsv1.0", "TLSv1.2"),
            ("tlsv1.1", "TLSv1.2"),
            ("tlsv1_0", "TLSv1_2"),
            ("tlsv1_1", "TLSv1_2"),
            ("1.0", "1.2"),
            ("1.1", "1.2"),
            ("tls_1_0", "TLS_1_2"),
            ("tls_1_1", "TLS_1_2"),
            ("policy-min-tls-1-0-2019-07", "Policy-Min-TLS-1-2-2019-07"),
        ] {
            assert_eq!(weak_tls_fix(weak), Some(fixed), "{weak}");
        }
        assert_eq!(weak_tls_fix("tls1_2"), None);
        assert_eq!(weak_tls_fix("1.3"), None);
    }
}
