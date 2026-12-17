//! Issues one mistake made (Node's `Types/DataSecurity/DataSecurityIssueGroup.ts` at
//! `9d77202ce4e`): issues of the same check, on stores of the same cloud that share what made
//! them, are one group, so the cause is fixed once. What made them is, strongest first, the
//! CloudFormation stack their own tag names; a tag that names a module, a stack or a component;
//! the identity that created them, as the cloud's change log names it; or a name pattern they
//! share.
//!
//! Pure: [`super::grouper`] reads the issues and their stores, and keeps the groups.

use ou_analytics_api::cloud_cost::numbers::locale_compare;
use ou_database_agent::js::{js_trim, utf16_prefix};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

/// The fewest issues a group holds (`MIN_ISSUES_PER_GROUP`).
pub const MIN_ISSUES_PER_GROUP: usize = 2;
/// The longest text a fact keeps of a tag, a stack, an identity or a pattern.
const MAX_FACT_VALUE_LENGTH: usize = 200;
/// The longest key a group is known by.
const MAX_GROUP_KEY_LENGTH: usize = 500;

/// The checks one mistake can fail on many stores at once
/// (`DATA_SECURITY_ISSUE_GROUP_CHECK_IDS`): each reads a store's own configuration, which the
/// code or the person that made the store set.
pub const GROUP_CHECK_IDS: [&str; 20] = [
    "public-read",
    "public-write",
    "public-access-not-blocked",
    "internet-reachable",
    "open-to-all-addresses",
    "snapshot-public",
    "snapshot-shared-externally",
    "shared-with-external-accounts",
    "not-encrypted-at-rest",
    "no-customer-managed-key",
    "encryption-in-transit-not-enforced",
    "weak-tls",
    "no-backups",
    "no-point-in-time-recovery",
    "deletion-protection-off",
    "deleted-data-not-recoverable",
    "access-not-logged",
    "shared-key-access",
    "object-acls-enabled",
    "residency-violation",
];

/// The operations a cloud's change log records when a store is created
/// (`DATA_STORE_CREATE_OPERATIONS`). Azure records a create and an update as the same write, so
/// it names no creator.
pub const CREATE_OPERATIONS: [&str; 19] = [
    "s3:CreateBucket",
    "rds:CreateDBInstance",
    "rds:CreateDBCluster",
    "rds:CreateDBSnapshot",
    "rds:CreateDBClusterSnapshot",
    "rds:CopyDBSnapshot",
    "rds:CopyDBClusterSnapshot",
    "dynamodb:CreateTable",
    "redshift:CreateCluster",
    "es:CreateDomain",
    "es:CreateElasticsearchDomain",
    "elasticfilesystem:CreateFileSystem",
    "elasticache:CreateCacheCluster",
    "elasticache:CreateReplicationGroup",
    "docdb-elastic:CreateCluster",
    "storage.buckets.create",
    "cloudsql.instances.create",
    "google.cloud.bigquery.v2.DatasetService.InsertDataset",
    "datasetservice.insert",
];

/// The tag CloudFormation writes on what a stack made: a fact, not a convention.
const CLOUDFORMATION_STACK_TAG_KEY: &str = "aws:cloudformation:stack-name";

/// What made a group's stores, strongest first (`DataSecurityIssueGroupCause`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Cause {
    /// The file or module that declares them, in a connected repository.
    DeclaredCode,
    /// The CloudFormation stack that made them.
    Stack,
    /// A tag that names what made them.
    Tags,
    /// The identity that created them.
    Creator,
    /// A name pattern they share.
    NamePattern,
}

impl Cause {
    /// As a group's row holds it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DeclaredCode => "DeclaredCode",
            Self::Stack => "Stack",
            Self::Tags => "Tags",
            Self::Creator => "Creator",
            Self::NamePattern => "NamePattern",
        }
    }
}

/// What a tag that names what made a store says it is (`DataSecurityIssueGroupTagRole`),
/// strongest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TagRole {
    /// A module.
    Module,
    /// A stack.
    Stack,
    /// A component.
    Component,
}

/// The code that declares a group's stores, as a Node server found it
/// (`DataSecurityIssueGroupCode`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupCode {
    /// The repository.
    pub repository_id: String,
    /// `acme/infra`.
    pub repository_name: String,
    /// The files or folders named after the module or stack, at most three.
    pub paths: Vec<String>,
    /// Terraform, CloudFormation, Bicep, Pulumi or Crossplane.
    pub code_kind: String,
    /// Why that repository.
    pub reason: String,
}

/// What every store of a group shares: what the group is (`DataSecurityIssueGroupFacts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupFacts {
    /// The fact the group is of.
    pub cause: Cause,
    /// Its issues' check.
    pub check_id: String,
    /// The tag the group is of.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag: Option<(String, String)>,
    /// What that tag says it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag_role: Option<TagRole>,
    /// Every tag that names what made them that all carry.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<(String, String)>,
    /// The CloudFormation stack that made them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stack_name: Option<String>,
    /// The identity that created them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub creator: Option<String>,
    /// The name pattern they share.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    /// The code that declares them, when it was found.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<GroupCode>,
    /// What they all are, where they all are: left out when they differ.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub store_kind: Option<String>,
    /// Their cloud.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Their region.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    /// Their account.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_number: Option<String>,
    /// The code their tags all say declares them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub managed_as_code: Option<String>,
}

/// A text of stored facts, trimmed and held to a length; none for anything else.
fn read_text(value: Option<&Value>) -> Option<String> {
    let text = js_trim(value?.as_str()?);
    (!text.is_empty()).then(|| utf16_prefix(text, MAX_FACT_VALUE_LENGTH).to_string())
}

fn read_pair(value: &Value) -> Option<(String, String)> {
    let [key, value] = value.as_array()?.as_slice() else {
        return None;
    };
    let (key, value) = (js_trim(key.as_str()?), js_trim(value.as_str()?));
    (!key.is_empty() && !value.is_empty()).then(|| (key.to_string(), value.to_string()))
}

fn read_code(value: &Value) -> Option<GroupCode> {
    let code = value.as_object()?;
    Some(GroupCode {
        repository_id: read_text(code.get("repositoryId"))?,
        repository_name: read_text(code.get("repositoryName"))?,
        paths: code
            .get("paths")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|path| read_text(Some(path)))
            .take(3)
            .collect(),
        code_kind: read_text(code.get("codeKind")).unwrap_or_default(),
        reason: read_text(code.get("reason")).unwrap_or_default(),
    })
}

impl GroupFacts {
    /// A group of `cause` on `check_id`, with nothing more said of its stores.
    pub fn new(cause: Cause, check_id: &str) -> Self {
        Self {
            cause,
            check_id: check_id.to_string(),
            tag: None,
            tag_role: None,
            tags: Vec::new(),
            stack_name: None,
            creator: None,
            pattern: None,
            code: None,
            store_kind: None,
            provider: None,
            region: None,
            account_number: None,
            managed_as_code: None,
        }
    }

    /// `readDataSecurityIssueGroupFacts`: facts as stored, or none this build can read.
    pub fn read(value: Option<&Value>) -> Option<Self> {
        let raw = value?.as_object()?;
        let text = |key: &str| read_text(raw.get(key));
        Some(Self {
            tag: raw.get("tag").and_then(read_pair),
            tag_role: raw
                .get("tagRole")
                .and_then(|role| TagRole::deserialize(role).ok()),
            tags: raw
                .get("tags")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(read_pair)
                .collect(),
            stack_name: text("stackName"),
            creator: text("creator"),
            pattern: text("pattern"),
            code: raw.get("code").and_then(read_code),
            store_kind: text("storeKind"),
            provider: text("provider"),
            region: text("region"),
            account_number: text("accountNumber"),
            managed_as_code: text("managedAsCode"),
            ..Self::new(
                Cause::deserialize(raw.get("cause")?).ok()?,
                raw.get("checkId")?.as_str()?,
            )
        })
    }

    /// `getIssueGroupOriginName`: the name the module or stack the group is of goes by.
    fn origin_name(&self) -> Option<&str> {
        self.stack_name.as_deref().or_else(|| {
            let (_, value) = self.tag.as_ref()?;
            matches!(self.tag_role?, TagRole::Module | TagRole::Stack).then_some(value.as_str())
        })
    }

    /// `withDeclaredCode`: the facts with the code that declares the stores - the strongest fact
    /// there is, when a file or folder named after the group's module or stack was found.
    pub fn with_declared_code(mut self, code: Option<GroupCode>) -> Self {
        let Some(code) = code else {
            return self;
        };
        if !code.paths.is_empty() && self.origin_name().is_some() {
            self.cause = Cause::DeclaredCode;
        }
        self.code = Some(code);
        self
    }

    /// The facts as a group's row keeps them.
    pub fn to_json(&self) -> Map<String, Value> {
        match serde_json::to_value(self) {
            Ok(Value::Object(facts)) => facts,
            _ => Map::new(),
        }
    }
}

/// A tag key folded: lower case, `_` read as `-` (`foldTagKey`).
fn fold_tag_key(key: &str) -> String {
    js_trim(key).to_lowercase().replace('_', "-")
}

/// `getCauseTagRole`: what a tag key says made the store; none for a tag that says nothing of it
/// - an environment, a team, a cost centre.
fn tag_role(key: &str) -> Option<TagRole> {
    match fold_tag_key(key).as_str() {
        "module" | "tf-module" | "terraform-module" | "terraform:module" | "tf:module"
        | "iac-module" => Some(TagRole::Module),
        "stack" | "stack-name" | "stackname" | "cdk-stack" | "pulumi:stack" | "pulumi-stack" => {
            Some(TagRole::Stack)
        }
        "component" | "blueprint" | "template" | "template-name" => Some(TagRole::Component),
        _ => None,
    }
}

/// `factValue`: a value as a fact keeps it - one line, held to a length.
fn fact_value(value: &str) -> String {
    let line = value.split_whitespace().collect::<Vec<_>>().join(" ");
    utf16_prefix(&line, MAX_FACT_VALUE_LENGTH).to_string()
}

/// A store's tags, each a text.
pub type Tags = BTreeMap<String, String>;

/// `getStoreStackName`: the CloudFormation stack a store's tags say made it.
pub fn stack_name(tags: &Tags) -> Option<String> {
    tags.iter()
        .find(|(key, _)| js_trim(key).eq_ignore_ascii_case(CLOUDFORMATION_STACK_TAG_KEY))
        .map(|(_, value)| fact_value(value))
        .filter(|name| !name.is_empty())
}

/// `getStoreCauseTags`: the tags of a store that name what made it, by key.
pub fn cause_tags(tags: &Tags) -> Vec<(String, String)> {
    tags.iter()
        .filter(|(key, _)| tag_role(key).is_some())
        .map(|(key, value)| (js_trim(key).to_string(), fact_value(value)))
        .filter(|(_, value)| !value.is_empty())
        .collect()
}

/// The rest of an AWS ARN of `service` after its account - `role/ci` of
/// `arn:aws:iam::123456789012:role/ci` - in any partition, whatever its case.
fn arn_resource<'a>(text: &'a str, service: &str) -> Option<&'a str> {
    let mut parts = text.splitn(6, ':');
    let is_arn = parts.next()?.eq_ignore_ascii_case("arn");
    let partition = parts.next()?.to_ascii_lowercase();
    let of = parts.next()?;
    let (region, account, resource) = (parts.next()?, parts.next()?, parts.next()?);
    let is_partition = partition
        .strip_prefix("aws")
        .is_some_and(|rest| rest.chars().all(|c| c.is_ascii_lowercase() || c == '-'));
    (is_arn
        && is_partition
        && of.eq_ignore_ascii_case(service)
        && region.is_empty()
        && account.chars().all(|c| c.is_ascii_digit()))
    .then_some(resource)
}

/// What follows `prefix` in `text`, whatever the prefix's case.
fn after<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let start = text.get(..prefix.len())?;
    start
        .eq_ignore_ascii_case(prefix)
        .then(|| &text[prefix.len()..])
}

/// `normalizeCreatorIdentity`: the identity that created a store, as a group compares it - an
/// AWS role by its name alone, as each run of a pipeline assumes it under a session of its own,
/// an IAM user by theirs, and anything else as the change log wrote it, lower-cased.
pub fn creator_identity(actor: &str) -> Option<String> {
    let text = fact_value(actor);
    if text.is_empty() {
        return None;
    }
    let last = |path: &str| {
        path.rsplit('/')
            .next()
            .filter(|name| !name.is_empty())
            .map(str::to_lowercase)
    };
    if let Some(role) = arn_resource(&text, "sts").and_then(|rest| after(rest, "assumed-role/")) {
        if let Some(name) = role.split('/').next().filter(|name| !name.is_empty()) {
            return Some(format!("role/{}", name.to_lowercase()));
        }
    }
    if let Some(resource) = arn_resource(&text, "iam") {
        if let Some(name) = after(resource, "role/").and_then(last) {
            return Some(format!("role/{name}"));
        }
        if let Some(name) = after(resource, "user/").and_then(last) {
            return Some(format!("user/{name}"));
        }
        if resource.eq_ignore_ascii_case("root") {
            return Some("root".to_string());
        }
    }
    Some(text.to_lowercase())
}

/// The words of a store's name that say nothing of what made it: kinds of store, environments,
/// clouds, places (`GENERIC_NAME_WORDS`).
const GENERIC_NAME_WORDS: &str = " aws gcp azure gcs s3 bucket buckets blob blobs storage store stores data db database databases table tables snapshot snapshots cluster instance account prod production prd dev develop development stage staging stg test testing qa uat sandbox demo preview main primary default new old tmp temp copy backup backups logs log files file the and for east west north south central northeast northwest southeast southwest global region zone us eu ap sa ca me af uk ";

/// A word of a name, with the separator after it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct NameWord {
    word: String,
    after: String,
}

/// `readNameWords`: a name as its words, read by `-`, `_` and `.`.
fn name_words(name: &str) -> Vec<NameWord> {
    let name = js_trim(name).to_lowercase();
    let mut words = Vec::new();
    let mut rest = name.as_str();
    loop {
        let end = rest.find(['-', '_', '.']);
        let word = &rest[..end.unwrap_or(rest.len())];
        let after = end.map_or("", |at| &rest[at..=at]);
        if !word.is_empty() {
            words.push(NameWord {
                word: word.to_string(),
                after: after.to_string(),
            });
        }
        match end {
            Some(at) => rest = &rest[at + 1..],
            None => return words,
        }
    }
}

/// `isDistinctiveNameWord`: whether a word of a name says something a pattern could be made of -
/// never a hash, an account number or a date.
fn is_distinctive(word: &str) -> bool {
    let is_hash = word.len() >= 8 && word.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'));
    let is_number = {
        let inner = word
            .strip_prefix(|c: char| c.is_ascii_lowercase())
            .unwrap_or(word);
        let inner = inner
            .strip_suffix(|c: char| c.is_ascii_lowercase())
            .unwrap_or(inner);
        inner.len() >= 4 && inner.chars().all(|c| c.is_ascii_digit())
    };
    word.encode_utf16().count() >= 3
        && word.chars().any(|c| c.is_ascii_lowercase())
        && !is_hash
        && !is_number
        && !GENERIC_NAME_WORDS.contains(&format!(" {word} "))
}

/// `getNamePatternCandidates`: the patterns a name could share with others, one per distinctive
/// word - `acme-exports-2023` gives `acme-*` and `*-exports-*` - each with its word.
fn name_patterns(name: &str) -> Vec<(String, String)> {
    let words = name_words(name);
    let mut found: Vec<(String, String)> = Vec::new();
    if words.len() < 2 {
        return found;
    }
    for (index, entry) in words
        .iter()
        .enumerate()
        .filter(|(_, e)| is_distinctive(&e.word))
    {
        let before = index
            .checked_sub(1)
            .map_or("", |index| words[index].after.as_str());
        let pattern = if index == 0 {
            format!("{}{}*", entry.word, entry.after)
        } else if index == words.len() - 1 {
            format!("*{before}{}", entry.word)
        } else {
            format!("*{before}{}{}*", entry.word, entry.after)
        };
        if !found.iter().any(|(known, _)| *known == pattern) {
            found.push((pattern, entry.word.clone()));
        }
    }
    found
}

/// `matchesNamePattern`: whether a name matches a pattern of words and `*`.
fn matches_pattern(name: &str, pattern: &str) -> bool {
    let name = js_trim(name).to_lowercase();
    let pattern = pattern.to_lowercase();
    let parts: Vec<&str> = pattern.split('*').collect();
    let [first, middle @ .., last] = parts.as_slice() else {
        return name == pattern;
    };
    let Some(rest) = name.strip_prefix(first) else {
        return false;
    };
    let Some(mut rest) = rest.strip_suffix(last) else {
        return false;
    };
    for part in middle {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    true
}

/// `refineNamePattern`: the narrowest pattern every name of a group matches - the words they all
/// start and end with, around a `*` - while it still holds the word the group is of.
fn refine_pattern(names: &[&str], pattern: &str, word: &str) -> String {
    let all: Vec<Vec<NameWord>> = names.iter().map(|name| name_words(name)).collect();
    let shortest = all.iter().map(Vec::len).min().unwrap_or(0);
    let Some(first) = all.first().filter(|_| all.len() >= 2 && shortest > 0) else {
        return pattern.to_string();
    };
    let same_from_start = |index: usize| all.iter().all(|words| words[index] == first[index]);
    // The word this many from the end, with the separator before it.
    let from_end = |words: &[NameWord], index: usize| -> Option<(String, String)> {
        let at = words.len().checked_sub(index + 1)?;
        let before = words.get(at.checked_sub(1)?)?;
        Some((words[at].word.clone(), before.after.clone()))
    };
    let same_from_end = |index: usize| {
        let of_first = from_end(first, index);
        of_first.is_some() && all.iter().all(|words| from_end(words, index) == of_first)
    };
    // At least one word is left for the `*`.
    let mut leading = 0;
    while leading + 1 < shortest && same_from_start(leading) {
        leading += 1;
    }
    let mut trailing = 0;
    while leading + trailing + 1 < shortest && same_from_end(trailing) {
        trailing += 1;
    }
    if leading == 0 && trailing == 0 {
        return pattern.to_string();
    }
    let mut refined: String = first[..leading]
        .iter()
        .flat_map(|entry| [entry.word.as_str(), entry.after.as_str()])
        .collect();
    refined.push('*');
    if trailing > 0 {
        let ends = &first[first.len() - trailing..];
        refined.push_str(&first[first.len() - trailing - 1].after);
        for (index, entry) in ends.iter().enumerate() {
            refined.push_str(&entry.word);
            if index + 1 < ends.len() {
                refined.push_str(&entry.after);
            }
        }
    }
    let is_narrower = refined.encode_utf16().count() > pattern.encode_utf16().count()
        && refined.contains(&word.to_lowercase())
        && names.iter().all(|name| matches_pattern(name, &refined));
    if is_narrower {
        refined
    } else {
        pattern.to_string()
    }
}

/// A store, as grouping reads it (`DataSecurityIssueGroupStore`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GroupStore {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its kind.
    pub kind: Option<String>,
    /// Its cloud.
    pub provider: Option<String>,
    /// Its region.
    pub region: Option<String>,
    /// Its account.
    pub account_number: Option<String>,
    /// Its cloud tags, as the inventory read them.
    pub tags: Tags,
    /// The code its tags say declares it.
    pub managed_as_code: Option<String>,
    /// The identity that created it ([`creator_identity`]), when the change log names it.
    pub creator: Option<String>,
}

/// An open issue, as grouping reads it (`DataSecurityIssueGroupIssue`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GroupIssue {
    /// The issue.
    pub id: String,
    /// Its check.
    pub check_id: String,
    /// Its store.
    pub data_store_id: String,
    /// The key of the group it is in now: it stays there while its store still shares that
    /// group's fact.
    pub group_key: Option<String>,
}

/// One fact a store could share with others (`CauseCandidate`).
#[derive(Debug, Clone)]
struct Candidate {
    origin_key: String,
    cause: Cause,
    rank: u8,
    tag: Option<(String, String)>,
    tag_role: Option<TagRole>,
    stack_name: Option<String>,
    creator: Option<String>,
    /// The pattern, and the word it is of.
    pattern: Option<(String, String)>,
}

impl Candidate {
    fn new(cause: Cause, rank: u8, origin_key: String) -> Self {
        Self {
            origin_key,
            cause,
            rank,
            tag: None,
            tag_role: None,
            stack_name: None,
            creator: None,
            pattern: None,
        }
    }
}

/// `getStoreCauseCandidates`: the facts a store could share with others, strongest first.
fn candidates_of(store: &GroupStore) -> Vec<Candidate> {
    let mut found = Vec::new();
    if let Some(name) = stack_name(&store.tags) {
        found.push(Candidate {
            stack_name: Some(name.clone()),
            ..Candidate::new(Cause::Stack, 0, format!("stack:{}", name.to_lowercase()))
        });
    }
    for (key, value) in cause_tags(&store.tags) {
        let Some(role) = tag_role(&key) else {
            continue;
        };
        let rank = match role {
            TagRole::Module => 1,
            TagRole::Stack => 2,
            TagRole::Component => 3,
        };
        let origin_key = format!("tag:{}={}", fold_tag_key(&key), value.to_lowercase());
        found.push(Candidate {
            tag: Some((key, value)),
            tag_role: Some(role),
            ..Candidate::new(Cause::Tags, rank, origin_key)
        });
    }
    if let Some(creator) = store.creator.clone().filter(|creator| !creator.is_empty()) {
        let origin_key = format!("creator:{}", creator.to_lowercase());
        found.push(Candidate {
            creator: Some(creator),
            ..Candidate::new(Cause::Creator, 4, origin_key)
        });
    }
    for (pattern, word) in name_patterns(&store.name) {
        let origin_key = format!("name:{pattern}");
        found.push(Candidate {
            pattern: Some((pattern, word)),
            ..Candidate::new(Cause::NamePattern, 5, origin_key)
        });
    }
    found.sort_by(|a, b| {
        a.rank
            .cmp(&b.rank)
            .then_with(|| locale_compare(&a.origin_key, &b.origin_key))
    });
    found
}

/// `getIssueGroupKey`: the key a group is known by - its check, its cloud and the fact it is of.
fn group_key(check_id: &str, provider: &str, origin_key: &str) -> String {
    let key = format!("{check_id}|{provider}|{origin_key}");
    utf16_prefix(&key, MAX_GROUP_KEY_LENGTH).to_string()
}

/// A group as grouping drafts it (`DataSecurityIssueGroupDraft`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupDraft {
    /// The key it is known by.
    pub key: String,
    /// Its issues' check.
    pub check_id: String,
    /// What it rests on.
    pub facts: GroupFacts,
    /// Its open issues, in their stores' name order.
    pub issue_ids: Vec<String>,
    /// Their stores, in the same order.
    pub data_store_ids: Vec<String>,
}

/// The value every store shares; none where two differ.
fn shared<'a>(mut values: impl Iterator<Item = Option<&'a String>>) -> Option<String> {
    let first = values.next()??;
    (!first.is_empty() && values.all(|value| value == Some(first))).then(|| first.clone())
}

/// `sharedCauseTags`: every tag naming what made a store that all the stores carry.
fn shared_tags(stores: &[&GroupStore]) -> Vec<(String, String)> {
    let Some((first, rest)) = stores.split_first() else {
        return Vec::new();
    };
    cause_tags(&first.tags)
        .into_iter()
        .filter(|(key, value)| {
            rest.iter().all(|store| {
                cause_tags(&store.tags).iter().any(|(other, held)| {
                    fold_tag_key(other) == fold_tag_key(key)
                        && held.to_lowercase() == value.to_lowercase()
                })
            })
        })
        .collect()
}

/// `getIssueGroupFacts`: the facts a group's stores share, for the fact the group is of.
fn facts_of(check_id: &str, candidate: &Candidate, stores: &[&GroupStore]) -> GroupFacts {
    let all = |of: fn(&GroupStore) -> &Option<String>| {
        shared(stores.iter().map(|store| of(store).as_ref()))
    };
    let names: Vec<&str> = stores.iter().map(|store| store.name.as_str()).collect();
    GroupFacts {
        tag: candidate.tag.clone(),
        tag_role: candidate.tag_role,
        tags: shared_tags(stores),
        stack_name: candidate.stack_name.clone(),
        creator: candidate.creator.clone(),
        pattern: candidate
            .pattern
            .as_ref()
            .map(|(pattern, word)| refine_pattern(&names, pattern, word)),
        store_kind: all(|store| &store.kind),
        provider: all(|store| &store.provider),
        region: all(|store| &store.region),
        account_number: all(|store| &store.account_number),
        managed_as_code: all(|store| &store.managed_as_code),
        ..GroupFacts::new(candidate.cause, check_id)
    }
}

/// The issues that could share one fact.
struct Bucket<'a> {
    key: String,
    candidate: Candidate,
    /// Issues already in the group, which never leave it for another.
    pinned: usize,
    /// Issues it could take.
    open: Vec<&'a GroupIssue>,
}

/// `groupIssuesByCause`: the open issues, grouped by what made their stores.
///
/// Only issues of one check on stores of one cloud are grouped together; an issue already in a
/// group stays in it while its store still shares the group's fact; of the rest, the strongest
/// fact takes its stores first and, of two as strong, the one more stores share. A new group
/// needs [`MIN_ISSUES_PER_GROUP`] issues; one an issue stays in is returned however few it holds.
pub fn group_issues(issues: &[GroupIssue], stores: &[GroupStore]) -> Vec<GroupDraft> {
    let by_id: HashMap<&str, &GroupStore> = stores
        .iter()
        .map(|store| (store.id.as_str(), store))
        .collect();
    // One check on one cloud at a time.
    let mut partitions: BTreeMap<(&str, String), Vec<&GroupIssue>> = BTreeMap::new();
    for issue in issues.iter().filter(|issue| !issue.check_id.is_empty()) {
        if let Some(store) = by_id.get(issue.data_store_id.as_str()) {
            let provider = store.provider.as_deref().unwrap_or_default().to_lowercase();
            partitions
                .entry((issue.check_id.as_str(), provider))
                .or_default()
                .push(issue);
        }
    }
    let mut drafts: Vec<GroupDraft> = partitions
        .iter()
        .flat_map(|((check_id, provider), issues)| {
            group_partition(check_id, provider, issues, &by_id)
        })
        .collect();
    drafts.sort_by(|a, b| {
        (b.issue_ids.len().cmp(&a.issue_ids.len()))
            .then_with(|| a.facts.cause.cmp(&b.facts.cause))
            .then_with(|| locale_compare(&a.key, &b.key))
    });
    drafts
}

fn group_partition(
    check_id: &str,
    provider: &str,
    issues: &[&GroupIssue],
    by_id: &HashMap<&str, &GroupStore>,
) -> Vec<GroupDraft> {
    let mut buckets: Vec<Bucket<'_>> = Vec::new();
    let mut bucket_at: HashMap<String, usize> = HashMap::new();
    // The bucket each issue ended up in.
    let mut assigned: HashMap<&str, usize> = HashMap::new();
    for issue in issues {
        let Some(store) = by_id.get(issue.data_store_id.as_str()) else {
            continue;
        };
        let keyed: Vec<(String, Candidate)> = candidates_of(store)
            .into_iter()
            .map(|candidate| {
                let key = group_key(check_id, provider, &candidate.origin_key);
                (key, candidate)
            })
            .collect();
        let stays_in = issue
            .group_key
            .as_deref()
            .filter(|key| keyed.iter().any(|(candidate, _)| candidate == key));
        for (key, candidate) in keyed {
            let at = *bucket_at.entry(key.clone()).or_insert_with(|| {
                buckets.push(Bucket {
                    key: key.clone(),
                    candidate,
                    pinned: 0,
                    open: Vec::new(),
                });
                buckets.len() - 1
            });
            match stays_in {
                Some(stays) if stays == key => {
                    buckets[at].pinned += 1;
                    assigned.insert(&issue.id, at);
                }
                Some(_) => {}
                None => buckets[at].open.push(issue),
            }
        }
    }
    // The strongest fact first, then the one more stores share: each round the best bucket takes
    // every issue no group took yet.
    loop {
        let best = buckets
            .iter()
            .enumerate()
            .filter_map(|(at, bucket)| {
                let left = bucket
                    .open
                    .iter()
                    .filter(|issue| !assigned.contains_key(issue.id.as_str()))
                    .count();
                let size = bucket.pinned + left;
                (left > 0 && (bucket.pinned > 0 || size >= MIN_ISSUES_PER_GROUP))
                    .then_some((at, size))
            })
            .min_by(|(a, a_size), (b, b_size)| {
                let (left, right) = (&buckets[*a], &buckets[*b]);
                (left.candidate.rank.cmp(&right.candidate.rank))
                    .then_with(|| b_size.cmp(a_size))
                    .then_with(|| locale_compare(&left.key, &right.key))
            });
        let Some((best, _)) = best else {
            break;
        };
        for issue in &buckets[best].open {
            assigned.entry(&issue.id).or_insert(best);
        }
    }
    let mut members: BTreeMap<usize, Vec<&GroupIssue>> = BTreeMap::new();
    for issue in issues {
        if let Some(at) = assigned.get(issue.id.as_str()) {
            members.entry(*at).or_default().push(issue);
        }
    }
    members
        .into_iter()
        .filter(|(at, list)| buckets[*at].pinned > 0 || list.len() >= MIN_ISSUES_PER_GROUP)
        .map(|(at, list)| {
            let bucket = &buckets[at];
            let mut held: Vec<(&GroupStore, &GroupIssue)> = list
                .into_iter()
                .filter_map(|issue| Some((*by_id.get(issue.data_store_id.as_str())?, issue)))
                .collect();
            held.sort_by(|(a, _), (b, _)| {
                locale_compare(&a.name, &b.name).then_with(|| a.id.cmp(&b.id))
            });
            let stores: Vec<&GroupStore> = held.iter().map(|(store, _)| *store).collect();
            GroupDraft {
                key: bucket.key.clone(),
                check_id: check_id.to_string(),
                facts: facts_of(check_id, &bucket.candidate, &stores),
                issue_ids: held.iter().map(|(_, issue)| issue.id.clone()).collect(),
                data_store_ids: stores.iter().map(|store| store.id.clone()).collect(),
            }
        })
        .collect()
}

/// Tags whose value names the tool that manages a resource.
const MANAGED_BY_TAG_KEYS: [&str; 10] = [
    "managed-by",
    "managed_by",
    "managedby",
    "provisioned-by",
    "provisioned_by",
    "provisionedby",
    "provisioner",
    "iac",
    "deployed-by",
    "deployedby",
];

/// What such a tag's value may name, and what the tool is called.
const IAC_TOOLS: [(&str, &str); 7] = [
    ("terraform", "Terraform"),
    ("opentofu", "OpenTofu"),
    ("pulumi", "Pulumi"),
    ("cloudformation", "CloudFormation"),
    ("cdk", "the AWS CDK"),
    ("bicep", "Bicep"),
    ("crossplane", "Crossplane"),
];

/// `CloudAiTargets.getManagedAsCode`: which code declares a store, from its tags, read in the
/// order PostgreSQL keeps a `jsonb` object's keys - the first that names a tool names it, and
/// CloudFormation's own tag over any.
pub fn managed_as_code(tags: &Tags) -> Option<String> {
    let stack = tags
        .iter()
        .find(|(key, _)| js_trim(key).eq_ignore_ascii_case(CLOUDFORMATION_STACK_TAG_KEY));
    if let Some((_, name)) = stack {
        let shown = utf16_prefix(name, 128);
        return Some(format!("CloudFormation stack \"{shown}\""));
    }
    let mut keys: Vec<&String> = tags.keys().collect();
    keys.sort_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
    keys.into_iter().find_map(|key| {
        let value = tags.get(key)?.to_lowercase();
        let key = js_trim(key).to_lowercase();
        if key == "goog-terraform-provisioned"
            || key == "terraform"
            || key.starts_with("terraform:")
            || key.starts_with("tf:")
        {
            return (js_trim(&value) != "false").then(|| "Terraform".to_string());
        }
        if key.starts_with("pulumi:") {
            return Some("Pulumi".to_string());
        }
        if !MANAGED_BY_TAG_KEYS.contains(&key.as_str()) {
            return None;
        }
        IAC_TOOLS
            .iter()
            .find(|(word, _)| value.contains(word))
            .map(|(_, name)| (*name).to_string())
    })
}

/// The groups' ids an issue may be told of once each, in the order first named.
pub(crate) fn distinct_ids(ids: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    ids.into_iter()
        .filter(|id| seen.insert(id.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tags(pairs: &[(&str, &str)]) -> Tags {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect()
    }

    #[test]
    fn a_creator_is_a_role_or_a_user_by_name() {
        for (actor, identity) in [
            (
                "arn:aws:sts::123456789012:assumed-role/Terraform-CI/run-42",
                Some("role/terraform-ci"),
            ),
            (
                "arn:aws-us-gov:iam::123456789012:role/ci/terraform",
                Some("role/terraform"),
            ),
            ("arn:aws:iam::123456789012:user/Alice", Some("user/alice")),
            ("arn:aws:iam::123456789012:root", Some("root")),
            ("Alice@Example.com", Some("alice@example.com")),
            ("  ", None),
        ] {
            assert_eq!(creator_identity(actor).as_deref(), identity, "{actor}");
        }
    }

    #[test]
    fn a_name_is_grouped_by_its_distinctive_words() {
        assert_eq!(
            name_patterns("acme-exports-2023"),
            vec![
                ("acme-*".to_string(), "acme".to_string()),
                ("*-exports-*".to_string(), "exports".to_string())
            ]
        );
        assert!(name_patterns("prod-data-bucket").is_empty());
        assert!(name_patterns("exports").is_empty());
        assert_eq!(
            refine_pattern(
                &["acme-exports-01", "acme-exports-02"],
                "*-exports-*",
                "exports"
            ),
            "acme-exports-*"
        );
        assert_eq!(
            refine_pattern(
                &["billing-exports-eu", "acme-exports-01"],
                "*-exports-*",
                "exports"
            ),
            "*-exports-*"
        );
        assert!(matches_pattern("a-web-site", "a-*-site"));
        assert!(!matches_pattern("a-site", "a-*-site"));
    }

    #[test]
    fn the_tool_that_declares_a_store_is_read_from_its_tags() {
        for (pairs, tool) in [
            (
                vec![
                    ("aws:cloudformation:stack-name", "web"),
                    ("terraform", "true"),
                ],
                Some("CloudFormation stack \"web\""),
            ),
            (vec![("terraform", "true")], Some("Terraform")),
            (vec![("terraform", "False")], None),
            (vec![("Managed-By", "OpenTofu 1.8")], Some("OpenTofu")),
            (vec![("managed-by", "alice")], None),
            (vec![("team", "terraform")], None),
        ] {
            assert_eq!(managed_as_code(&tags(&pairs)).as_deref(), tool, "{pairs:?}");
        }
    }

    #[test]
    fn stored_facts_are_read_defensively_and_keep_the_code_found_before() {
        let stored = json!({
            "cause": "DeclaredCode",
            "checkId": "public-read",
            "tag": ["module", "static-site"],
            "tagRole": "Module",
            "tags": [["module", "static-site"], ["x"]],
            "region": " eu-west-1 ",
            "code": { "repositoryId": "r", "repositoryName": "acme/infra", "paths": ["modules/static-site"], "codeKind": "Terraform", "reason": "Name" },
            "codeLookedUpAt": "2026-12-16T08:00:00.000Z",
        });
        let facts = GroupFacts::read(Some(&stored));
        let code = facts.as_ref().and_then(|facts| facts.code.clone());
        assert_eq!(
            facts
                .as_ref()
                .and_then(|facts| facts.region.clone())
                .as_deref(),
            Some("eu-west-1")
        );
        let fresh = GroupFacts {
            tag: Some(("module".to_string(), "static-site".to_string())),
            tag_role: Some(TagRole::Module),
            ..GroupFacts::new(Cause::Tags, "public-read")
        };
        assert_eq!(
            fresh.clone().with_declared_code(code).cause,
            Cause::DeclaredCode
        );
        assert_eq!(fresh.with_declared_code(None).cause, Cause::Tags);
        assert_eq!(
            GroupFacts::read(Some(&json!({ "cause": "Whim", "checkId": "x" }))),
            None
        );
        assert_eq!(GroupFacts::read(Some(&json!(["x"]))), None);
    }
}
