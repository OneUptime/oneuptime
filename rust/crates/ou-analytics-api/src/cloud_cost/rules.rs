//! The rules a cost group and a filter budget sort costs by, as Node's
//! `Types/Cloud/CloudCostRules` reads them and `CloudCostAllocationQuery` turns them into
//! ClickHouse SQL: a rule matches a cost when all of its conditions do, the rules when any of
//! them does. What a condition reads beyond the cost's own columns - the teams that own a
//! resource, the labels of a resource or an account, the App Platforms environments and apps
//! it names - is read from PostgreSQL first (`CloudCostAllocationFacts`) and sent along.

use crate::cloud_cost::platforms::{
    billed_app_name, billed_services, ELASTIC_BEANSTALK, ELASTIC_BEANSTALK_ENVIRONMENT_TAG,
};
use md5::{Digest, Md5};
use ou_db_ch::{ParamOptions, Statement};
use ou_model_hooks::js;
use ou_wire::LIMIT_PER_PROJECT;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use uuid::Uuid;

/// At most this many rules a filter.
pub const MAX_RULES: usize = 25;
/// At most this many conditions a rule.
pub const MAX_CONDITIONS_PER_RULE: usize = 20;
/// At most this many values a condition.
pub const MAX_VALUES_PER_CONDITION: usize = 200;
/// A value's longest.
pub const RULE_VALUE_MAX_LENGTH: usize = 1024;
/// A tag key's longest.
pub const TAG_KEY_MAX_LENGTH: usize = 128;
/// A tag value's longest.
pub const TAG_VALUE_MAX_LENGTH: usize = 256;
/// The resources one read sends facts of; more are read in parts by the first character of
/// their hash (`CLOUD_COST_FACTS_PER_READ`).
pub const FACTS_PER_READ: usize = 8000;

/// A cost's resource, as ClickHouse hashes it to match the facts sent.
pub const RESOURCE_HASH_SQL: &str = "left(hex(MD5(resourceId)), 16)";

/// What a condition reads of a cost (`CloudCostRuleField`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Field {
    /// The cost's cloud account (its row id).
    Account,
    /// Its cloud: aws, azure or gcp.
    Provider,
    /// Its service.
    Service,
    /// Its region.
    Region,
    /// Its resource's id.
    Resource,
    /// One of its tags.
    Tag,
    /// A team that owns its resource.
    OwnerTeam,
    /// A label of its resource or account.
    Label,
    /// The app platform environment it ran in.
    Environment,
    /// The app it ran for.
    App,
    /// The Kubernetes cluster it ran in.
    KubernetesCluster,
    /// The Kubernetes namespace it ran in.
    KubernetesNamespace,
}

impl Field {
    fn read(value: &str) -> Option<Self> {
        Some(match value {
            "account" => Self::Account,
            "provider" => Self::Provider,
            "service" => Self::Service,
            "region" => Self::Region,
            "resource" => Self::Resource,
            "tag" => Self::Tag,
            "ownerTeam" => Self::OwnerTeam,
            "label" => Self::Label,
            "environment" => Self::Environment,
            "app" => Self::App,
            "kubernetesCluster" => Self::KubernetesCluster,
            "kubernetesNamespace" => Self::KubernetesNamespace,
            _ => return None,
        })
    }

    /// How the field is written.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Account => "account",
            Self::Provider => "provider",
            Self::Service => "service",
            Self::Region => "region",
            Self::Resource => "resource",
            Self::Tag => "tag",
            Self::OwnerTeam => "ownerTeam",
            Self::Label => "label",
            Self::Environment => "environment",
            Self::App => "app",
            Self::KubernetesCluster => "kubernetesCluster",
            Self::KubernetesNamespace => "kubernetesNamespace",
        }
    }

    /// The fields whose values are record ids (`CLOUD_COST_ID_FIELDS`).
    fn is_id_field(self) -> bool {
        matches!(
            self,
            Self::Account
                | Self::OwnerTeam
                | Self::Label
                | Self::Environment
                | Self::App
                | Self::KubernetesCluster
        )
    }

    /// `CLOUD_COST_FIELD_OPERATORS`.
    fn operators(self) -> &'static [Operator] {
        const CHOICE: &[Operator] = &[Operator::Is, Operator::IsNot];
        const TEXT: &[Operator] = &[
            Operator::Is,
            Operator::IsNot,
            Operator::Contains,
            Operator::DoesNotContain,
            Operator::StartsWith,
            Operator::EndsWith,
        ];
        const TAG: &[Operator] = &[
            Operator::Is,
            Operator::IsNot,
            Operator::Contains,
            Operator::DoesNotContain,
            Operator::StartsWith,
            Operator::EndsWith,
            Operator::Exists,
            Operator::DoesNotExist,
        ];
        match self {
            Self::Service | Self::Region | Self::Resource | Self::KubernetesNamespace => TEXT,
            Self::Tag => TAG,
            _ => CHOICE,
        }
    }
}

/// How a condition compares (`CloudCostRuleOperator`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operator {
    /// Is one of the values.
    Is,
    /// Is none of them.
    IsNot,
    /// Contains one of them.
    Contains,
    /// Contains none of them.
    DoesNotContain,
    /// Starts with one of them.
    StartsWith,
    /// Ends with one of them.
    EndsWith,
    /// The tag is there.
    Exists,
    /// The tag is not there.
    DoesNotExist,
}

impl Operator {
    fn read(value: &str) -> Option<Self> {
        Some(match value {
            "is" => Self::Is,
            "isNot" => Self::IsNot,
            "contains" => Self::Contains,
            "doesNotContain" => Self::DoesNotContain,
            "startsWith" => Self::StartsWith,
            "endsWith" => Self::EndsWith,
            "exists" => Self::Exists,
            "doesNotExist" => Self::DoesNotExist,
            _ => return None,
        })
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Is => "is",
            Self::IsNot => "isNot",
            Self::Contains => "contains",
            Self::DoesNotContain => "doesNotContain",
            Self::StartsWith => "startsWith",
            Self::EndsWith => "endsWith",
            Self::Exists => "exists",
            Self::DoesNotExist => "doesNotExist",
        }
    }

    fn is_valueless(self) -> bool {
        matches!(self, Self::Exists | Self::DoesNotExist)
    }

    pub(crate) fn is_negated(self) -> bool {
        matches!(
            self,
            Self::IsNot | Self::DoesNotContain | Self::DoesNotExist
        )
    }
}

/// One condition of a rule (`CloudCostRuleCondition`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Condition {
    /// What it reads.
    pub field: Field,
    /// How it compares.
    pub operator: Operator,
    /// The tag's key, of a tag condition.
    pub key: Option<String>,
    /// What it compares with.
    pub values: Vec<String>,
}

/// A rule: all of its conditions (`CloudCostRule`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    /// Its conditions.
    pub conditions: Vec<Condition>,
}

/// Node's `isIdText`: a hyphenated UUID, of either case.
fn is_id_text(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// `readCloudCostRules`: the rules as stored, each condition checked; the first problem
/// found otherwise, in Node's words.
pub fn read_rules(value: Option<&Value>) -> Result<Vec<Rule>, String> {
    let rules = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(rules)) => rules,
        Some(_) => {
            return Err("A cost group's rules must be a list. Send each rule as an object with its conditions.".to_string());
        }
    };
    if rules.len() > MAX_RULES {
        return Err(format!(
            "A cost group can have at most {MAX_RULES} rules. Combine some of them, or split the group in two."
        ));
    }
    let mut read = Vec::with_capacity(rules.len());
    for (rule_index, rule) in rules.iter().enumerate() {
        let rule_number = rule_index + 1;
        let Some(conditions) = rule
            .as_object()
            .and_then(|r| r.get("conditions"))
            .and_then(Value::as_array)
        else {
            return Err(format!(
                "Rule {rule_number} must be an object with a list of conditions."
            ));
        };
        if conditions.is_empty() {
            return Err(format!(
                "Rule {rule_number} has no conditions. Add a condition, or remove the rule."
            ));
        }
        if conditions.len() > MAX_CONDITIONS_PER_RULE {
            return Err(format!(
                "Rule {rule_number} can have at most {MAX_CONDITIONS_PER_RULE} conditions."
            ));
        }
        let mut read_conditions = Vec::with_capacity(conditions.len());
        for (condition_index, condition) in conditions.iter().enumerate() {
            read_conditions.push(read_condition(condition, rule_number, condition_index + 1)?);
        }
        read.push(Rule {
            conditions: read_conditions,
        });
    }
    Ok(read)
}

fn read_condition(
    condition: &Value,
    rule_number: usize,
    condition_number: usize,
) -> Result<Condition, String> {
    let prefix = format!("Rule {rule_number}, condition {condition_number}");
    let Some(record) = condition.as_object() else {
        return Err(format!(
            "{prefix} must be an object with a field, an operator and values."
        ));
    };
    let Some(field) = record
        .get("field")
        .and_then(Value::as_str)
        .and_then(Field::read)
    else {
        return Err(format!(
            "{prefix} has no field OneUptime knows. Use one of: account, provider, service, region, resource, tag, ownerTeam, label, environment, app, kubernetesCluster, kubernetesNamespace."
        ));
    };
    let operator = record
        .get("operator")
        .and_then(Value::as_str)
        .and_then(Operator::read)
        .filter(|operator| field.operators().contains(operator));
    let Some(operator) = operator else {
        let allowed: Vec<&str> = field.operators().iter().map(|o| o.as_str()).collect();
        return Err(format!(
            "{prefix} cannot use that operator on {}. Use one of: {}.",
            field.as_str(),
            allowed.join(", ")
        ));
    };
    let mut key = None;
    if field == Field::Tag {
        let tag_key = record
            .get("key")
            .and_then(Value::as_str)
            .map(|k| js::trim(k).to_string())
            .unwrap_or_default();
        if tag_key.is_empty() {
            return Err(format!("{prefix} needs the tag's key."));
        }
        if js::length(&tag_key) > TAG_KEY_MAX_LENGTH {
            return Err(format!(
                "{prefix}: a tag's key is at most {TAG_KEY_MAX_LENGTH} characters."
            ));
        }
        key = Some(tag_key);
    }
    if operator.is_valueless() {
        return Ok(Condition {
            field,
            operator,
            key,
            values: Vec::new(),
        });
    }
    let raw_values = match record.get("values") {
        Some(Value::Array(values)) if !values.is_empty() => values,
        _ => return Err(format!("{prefix} needs at least one value.")),
    };
    if raw_values.len() > MAX_VALUES_PER_CONDITION {
        return Err(format!(
            "{prefix} can have at most {MAX_VALUES_PER_CONDITION} values."
        ));
    }
    let max_length = if field == Field::Tag {
        TAG_VALUE_MAX_LENGTH
    } else {
        RULE_VALUE_MAX_LENGTH
    };
    let mut values: Vec<String> = Vec::new();
    for raw in raw_values {
        let text = match raw {
            Value::String(_) | Value::Number(_) | Value::Bool(_) => {
                js::trim(&js::to_string(raw)).to_string()
            }
            _ => return Err(format!("{prefix} has a value that is not text.")),
        };
        if text.is_empty() && !matches!(field, Field::Region | Field::Resource) {
            return Err(format!("{prefix} has an empty value."));
        }
        if js::length(&text) > max_length {
            return Err(format!(
                "{prefix} has a value longer than {max_length} characters."
            ));
        }
        if field.is_id_field() && !is_id_text(&text) {
            return Err(format!(
                "{prefix} has a value that is not an ID. Pick the {} from the list.",
                field.as_str()
            ));
        }
        if field == Field::Provider
            && !["aws", "azure", "gcp"].contains(&text.to_lowercase().as_str())
        {
            return Err(format!("{prefix}: the cloud is aws, azure or gcp."));
        }
        let kept = if field.is_id_field() || field == Field::Provider {
            text.to_lowercase()
        } else {
            text
        };
        if !values
            .iter()
            .any(|existing| existing.to_lowercase() == kept.to_lowercase())
        {
            values.push(kept);
        }
    }
    Ok(Condition {
        field,
        operator,
        key,
        values,
    })
}

impl Condition {
    /// The condition as it is kept: its key only when it has one.
    fn to_json(&self) -> Value {
        let mut condition = Map::new();
        condition.insert("field".to_string(), json!(self.field.as_str()));
        condition.insert("operator".to_string(), json!(self.operator.as_str()));
        if let Some(key) = &self.key {
            condition.insert("key".to_string(), json!(key));
        }
        condition.insert("values".to_string(), json!(self.values));
        Value::Object(condition)
    }
}

/// The rules as a cost group and a budget keep them: what [`read_rules`] read of them, its
/// values trimmed and without repeats.
pub fn rules_json(rules: &[Rule]) -> Value {
    rules
        .iter()
        .map(|rule| {
            let conditions: Vec<Value> = rule.conditions.iter().map(Condition::to_json).collect();
            json!({ "conditions": conditions })
        })
        .collect()
}

/// The fields a filter's rules read (`getCloudCostRuleFields`).
pub fn rule_fields(rules: &[Rule]) -> BTreeSet<Field> {
    rules
        .iter()
        .flat_map(|rule| rule.conditions.iter().map(|c| c.field))
        .collect()
}

/// The ids a filter's rules name for one field, in lower case (`getCloudCostRuleIds`).
pub fn rule_ids(rules: &[Rule], field: Field) -> Vec<String> {
    let ids: BTreeSet<String> = rules
        .iter()
        .flat_map(|rule| rule.conditions.iter())
        .filter(|condition| condition.field == field)
        .flat_map(|condition| condition.values.iter().map(|v| v.to_lowercase()))
        .collect();
    ids.into_iter().collect()
}

/// What makes a cost an App Platforms environment's (`CloudCostEnvironmentFact`): its
/// platform's services in its account and Region, or - an Elastic Beanstalk environment -
/// what carries Elastic Beanstalk's tag there. A cost with no Region is the account's only
/// environment of the platform's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvironmentFact {
    /// Its row id, lower case.
    pub id: String,
    /// Its platform (`ManagedCloudPlatform`): what its apps' resource ids are read by.
    pub platform: String,
    /// The account's id in its cloud, lower case.
    pub account_id: String,
    /// Its Region, lower case.
    pub region: String,
    /// The platform's billed services, lower case; none for Elastic Beanstalk.
    pub services: Vec<String>,
    /// Whether it is an Elastic Beanstalk environment.
    pub is_elastic_beanstalk: bool,
    /// Whether it is its account's only environment of its platform.
    pub is_only_of_platform_in_account: bool,
}

/// What makes a cost an app's (`CloudCostAppFact`): its environment's, and billed to one of
/// the app's resources - or, on Elastic Beanstalk, tagged with its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppFact {
    /// Its row id, lower case.
    pub id: String,
    /// Its environment's row id, lower case.
    pub environment_id: String,
    /// The resources its platform bills it under, lower case.
    pub resource_ids: Vec<String>,
    /// An Elastic Beanstalk app's environment name, lower case.
    pub elastic_beanstalk_name: Option<String>,
}

/// What the rules read beyond a cost's own columns (`CloudCostQueryFacts`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Facts {
    /// Each resource with a fact, by the hash ClickHouse matches it by.
    pub resource_hashes: Vec<String>,
    /// The class of facts of each, 1 first.
    pub resource_classes: Vec<u32>,
    /// Each class's owner teams, comma separated.
    pub class_owners: Vec<String>,
    /// Each class's labels.
    pub class_labels: Vec<Vec<String>>,
    /// Each account's labels, by the account's row id in lower case.
    pub account_labels: BTreeMap<String, Vec<String>>,
    /// The project's App Platforms environments, when a rule names an environment or an app.
    pub environments: Vec<EnvironmentFact>,
    /// The apps a rule names.
    pub apps: Vec<AppFact>,
    /// Whether a cost of a resource several teams own is split among them.
    pub splits_by_owner: bool,
}

/// An App Platforms environment as it is stored: its id, platform, account and Region.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvironmentRow {
    /// Its row id.
    pub id: String,
    /// Its platform.
    pub platform: String,
    /// The account's id in its cloud.
    pub account_id: String,
    /// Its Region.
    pub region: String,
}

/// An app a rule names, as it is stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppRow {
    /// Its row id.
    pub id: String,
    /// Its environment's row id.
    pub environment_id: String,
    /// Its name.
    pub name: String,
    /// What keeps two apps of one name apart: an Elastic Beanstalk environment's name.
    pub group_name: Option<String>,
}

/// A billed resource of an App Platforms service (`CloudCostPlatformResourceRow`): what an
/// app's resources are found in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformResourceRow {
    /// The account's id in its cloud.
    pub account_id: String,
    /// The Region.
    pub region: String,
    /// The service.
    pub service: String,
    /// The resource.
    pub resource_id: String,
}

/// `CloudCostAllocationFacts.toEnvironmentFacts`: environments as a rule reads them - account
/// and Region in lower case, the platform's services, and whether each is its account's only
/// one of its platform, which takes the account's costs with no Region.
pub fn to_environment_facts(environments: &[EnvironmentRow]) -> Vec<EnvironmentFact> {
    let known: Vec<&EnvironmentRow> = environments
        .iter()
        .filter(|environment| !environment.id.is_empty() && !environment.platform.is_empty())
        .collect();
    known
        .iter()
        .map(|environment| {
            let account_id = environment.account_id.trim().to_lowercase();
            let same_kind = known
                .iter()
                .filter(|other| {
                    other.platform == environment.platform
                        && other.account_id.trim().to_lowercase() == account_id
                })
                .count();
            EnvironmentFact {
                id: environment.id.to_lowercase(),
                platform: environment.platform.clone(),
                account_id,
                region: environment.region.trim().to_lowercase(),
                services: billed_services(&environment.platform)
                    .iter()
                    .map(|service| service.to_lowercase())
                    .collect(),
                is_elastic_beanstalk: environment.platform == ELASTIC_BEANSTALK,
                is_only_of_platform_in_account: same_kind == 1,
            }
        })
        .collect()
}

/// `CloudCostAllocationFacts.findEnvironment`: the environment a platform's cost row is of -
/// the one of its service in its account and Region, or, for a row with no Region, the
/// account's only one of the service.
pub fn find_environment<'a>(
    row: &PlatformResourceRow,
    environments: &'a [EnvironmentFact],
) -> Option<&'a EnvironmentFact> {
    let account_id = row.account_id.trim().to_lowercase();
    let service = row.service.trim().to_lowercase();
    let region = row.region.trim().to_lowercase();
    let of_service: Vec<&EnvironmentFact> = environments
        .iter()
        .filter(|environment| {
            !environment.is_elastic_beanstalk
                && environment.account_id == account_id
                && environment.services.contains(&service)
        })
        .collect();
    if let Some(in_region) = of_service
        .iter()
        .find(|environment| environment.region == region)
    {
        return Some(in_region);
    }
    match of_service.as_slice() {
        [only] if region.is_empty() => Some(only),
        _ => None,
    }
}

/// Whether the apps need the platforms' billed resources read to find theirs: one of them
/// runs in an environment that is not Elastic Beanstalk's.
pub fn apps_need_platform_rows(apps: &[AppRow], environments: &[EnvironmentFact]) -> bool {
    apps.iter().any(|app| {
        let environment_id = app.environment_id.to_lowercase();
        environments.iter().any(|environment| {
            environment.id == environment_id && !environment.is_elastic_beanstalk
        })
    })
}

/// `CloudCostAllocationFacts.toAppFacts`: each app with the resources its platform bills it
/// under - found by its name in their ids, in its own environment - or, on Elastic Beanstalk,
/// its environment's name.
pub fn to_app_facts(
    apps: &[AppRow],
    environments: &[EnvironmentFact],
    rows: &[PlatformResourceRow],
) -> Vec<AppFact> {
    apps.iter()
        .map(|app| {
            let environment_id = app.environment_id.to_lowercase();
            let id = app.id.to_lowercase();
            let Some(environment) = environments
                .iter()
                .find(|candidate| candidate.id == environment_id)
            else {
                return AppFact {
                    id,
                    environment_id,
                    resource_ids: Vec::new(),
                    elastic_beanstalk_name: None,
                };
            };
            if environment.is_elastic_beanstalk {
                return AppFact {
                    id,
                    environment_id,
                    resource_ids: Vec::new(),
                    elastic_beanstalk_name: Some(
                        app.group_name
                            .as_deref()
                            .unwrap_or_default()
                            .trim()
                            .to_lowercase(),
                    ),
                };
            }
            let name = app.name.trim().to_lowercase();
            let mut resource_ids: BTreeSet<String> = BTreeSet::new();
            for row in rows {
                let Some(of) = find_environment(row, environments) else {
                    continue;
                };
                if of.id != environment_id {
                    continue;
                }
                let billed = billed_app_name(&environment.platform, &row.resource_id);
                if billed.is_some_and(|billed| billed.trim().to_lowercase() == name) {
                    resource_ids.insert(row.resource_id.to_lowercase());
                }
            }
            AppFact {
                id,
                environment_id,
                resource_ids: resource_ids.into_iter().collect(),
                elastic_beanstalk_name: None,
            }
        })
        .collect()
}

/// `getCloudCostResourceKey`: an Azure ARM id in lower case, any other as its cloud writes it.
pub fn resource_key(provider: &str, provider_resource_id: &str) -> String {
    let id = provider_resource_id.trim();
    if provider.eq_ignore_ascii_case("azure") {
        id.to_lowercase()
    } else {
        id.to_string()
    }
}

/// `hashCloudCostResourceKey`: the first 16 hex digits of the key's MD5, upper case - what
/// `left(hex(MD5(resourceId)), 16)` gives in ClickHouse.
pub fn hash_resource_key(key: &str) -> String {
    let digest = Md5::digest(key.as_bytes());
    let mut hex_digest = hex::encode_upper(digest);
    hex_digest.truncate(16);
    hex_digest
}

/// `readIds` of `array_agg(...)::text[]`: the ids, in lower case.
fn read_ids(ids: Vec<Option<String>>) -> Vec<String> {
    ids.into_iter()
        .flatten()
        .map(|id| id.to_lowercase())
        .filter(|id| !id.is_empty())
        .collect()
}

/// A resource's fact row: its provider, its id at the provider, and the ids it has.
type ResourceFactRow = (Option<String>, Option<String>, Vec<Option<String>>);

/// `byResourceKey`: the ids of each resource, by its key.
fn by_resource_key(rows: Vec<ResourceFactRow>) -> BTreeMap<String, BTreeSet<String>> {
    let mut facts: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (provider, provider_resource_id, ids) in rows {
        let key = resource_key(
            provider.as_deref().unwrap_or_default(),
            provider_resource_id.as_deref().unwrap_or_default(),
        );
        if key.is_empty() {
            continue;
        }
        facts.entry(key).or_default().extend(read_ids(ids));
    }
    facts
}

async fn resource_fact_rows(
    pool: &PgPool,
    sql: &'static str,
    project_id: Uuid,
    label_ids: Option<&[String]>,
) -> Result<BTreeMap<String, BTreeSet<String>>, sqlx::Error> {
    let mut query = sqlx::query(sql).bind(project_id);
    if let Some(label_ids) = label_ids {
        query = query.bind(label_ids);
    }
    let rows = query.fetch_all(pool).await?;
    let mut read = Vec::with_capacity(rows.len());
    for row in rows {
        read.push((
            row.try_get::<Option<String>, _>("provider")?,
            row.try_get::<Option<String>, _>("providerResourceId")?,
            row.try_get::<Option<Vec<Option<String>>>, _>("ids")?
                .unwrap_or_default(),
        ));
    }
    Ok(by_resource_key(read))
}

/// `CloudCostAllocationFacts.load`, for the facts the Rust server reads: the teams that own
/// each resource, when a rule asks about owners, and the labels the rules name, of resources
/// and of accounts.
pub async fn load_facts(
    pool: &PgPool,
    project_id: Uuid,
    rules: &[Rule],
) -> Result<Facts, sqlx::Error> {
    let fields = rule_fields(rules);
    let asks_owners = fields.contains(&Field::OwnerTeam);
    let label_ids = if fields.contains(&Field::Label) {
        rule_ids(rules, Field::Label)
    } else {
        Vec::new()
    };
    let owners = if asks_owners {
        resource_fact_rows(
            pool,
            r#"SELECT r."cloudProvider" AS "provider", r."providerResourceId" AS "providerResourceId",
                      array_agg(DISTINCT o."teamId"::text) AS "ids"
                 FROM "CloudResourceOwnerTeam" o
                 JOIN "CloudResource" r ON r."_id" = o."cloudResourceId"
                WHERE o."projectId" = $1
                  AND r."projectId" = $1
                  AND o."deletedAt" IS NULL
                  AND r."deletedAt" IS NULL
                  AND COALESCE(r."providerResourceId", '') <> ''
                GROUP BY r."_id", r."cloudProvider", r."providerResourceId""#,
            project_id,
            None,
        )
        .await?
    } else {
        BTreeMap::new()
    };
    let (resource_labels, account_labels) = if label_ids.is_empty() {
        (BTreeMap::new(), BTreeMap::new())
    } else {
        let resource_labels = resource_fact_rows(
            pool,
            r#"SELECT r."cloudProvider" AS "provider", r."providerResourceId" AS "providerResourceId",
                      array_agg(DISTINCT l."labelId"::text) AS "ids"
                 FROM "CloudResourceLabel" l
                 JOIN "CloudResource" r ON r."_id" = l."cloudResourceId"
                WHERE r."projectId" = $1
                  AND r."deletedAt" IS NULL
                  AND COALESCE(r."providerResourceId", '') <> ''
                  AND l."labelId"::text = ANY($2::text[])
                GROUP BY r."_id", r."cloudProvider", r."providerResourceId""#,
            project_id,
            Some(&label_ids),
        )
        .await?;
        let rows = sqlx::query(
            r#"SELECT a."_id"::text AS "accountId", array_agg(DISTINCT l."labelId"::text) AS "ids"
                 FROM "CloudAccountLabel" l
                 JOIN "CloudAccount" a ON a."_id" = l."cloudAccountId"
                WHERE a."projectId" = $1
                  AND a."deletedAt" IS NULL
                  AND l."labelId"::text = ANY($2::text[])
                GROUP BY a."_id""#,
        )
        .bind(project_id)
        .bind(&label_ids)
        .fetch_all(pool)
        .await?;
        let mut accounts = BTreeMap::new();
        for row in rows {
            let account: String = row.try_get("accountId")?;
            let ids: Option<Vec<Option<String>>> = row.try_get("ids")?;
            accounts.insert(account.to_lowercase(), read_ids(ids.unwrap_or_default()));
        }
        (resource_labels, accounts)
    };
    let mut facts = to_resource_classes(&owners, &resource_labels);
    facts.account_labels = account_labels;
    facts.splits_by_owner = asks_owners;
    if fields.contains(&Field::Environment) || fields.contains(&Field::App) {
        facts.environments = to_environment_facts(&read_environments(pool, project_id).await?);
    }
    Ok(facts)
}

/// `CloudCostAllocationFacts.readEnvironments`: the project's App Platforms environments.
pub async fn read_environments(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<EnvironmentRow>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id"::text AS "id", "cloudPlatform", "cloudAccountId", "cloudRegion"
             FROM "CloudResource"
            WHERE "projectId" = $1
              AND "cloudResourceKind" = 'environment'
              AND "deletedAt" IS NULL
            ORDER BY "createdAt" DESC, "_id" ASC
            LIMIT $2"#,
    )
    .bind(project_id)
    .bind(i64::from(LIMIT_PER_PROJECT))
    .fetch_all(pool)
    .await?;
    let mut environments = Vec::with_capacity(rows.len());
    for row in rows {
        environments.push(EnvironmentRow {
            id: row.try_get("id")?,
            platform: row
                .try_get::<Option<String>, _>("cloudPlatform")?
                .unwrap_or_default(),
            account_id: row
                .try_get::<Option<String>, _>("cloudAccountId")?
                .unwrap_or_default(),
            region: row
                .try_get::<Option<String>, _>("cloudRegion")?
                .unwrap_or_default(),
        });
    }
    Ok(environments)
}

/// The apps a rule names (`CloudCostAllocationFacts.readApps`' lookup), of the project.
pub async fn read_apps(
    pool: &PgPool,
    project_id: Uuid,
    app_ids: &[String],
) -> Result<Vec<AppRow>, sqlx::Error> {
    if app_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query(
        r#"SELECT "_id"::text AS "id", "cloudResourceId"::text AS "environmentId", "name", "groupName"
             FROM "CloudApp"
            WHERE "projectId" = $1
              AND "_id"::text = ANY($2::text[])
              AND "deletedAt" IS NULL
            ORDER BY "createdAt" DESC, "_id" ASC
            LIMIT $3"#,
    )
    .bind(project_id)
    .bind(app_ids)
    .bind(i64::from(LIMIT_PER_PROJECT))
    .fetch_all(pool)
    .await?;
    let mut apps = Vec::with_capacity(rows.len());
    for row in rows {
        apps.push(AppRow {
            id: row.try_get("id")?,
            environment_id: row
                .try_get::<Option<String>, _>("environmentId")?
                .unwrap_or_default(),
            name: row
                .try_get::<Option<String>, _>("name")?
                .unwrap_or_default(),
            group_name: row
                .try_get::<Option<String>, _>("groupName")?
                .filter(|name| !name.is_empty()),
        });
    }
    Ok(apps)
}

/// `CloudCostAllocationFacts.toResourceClasses`: the resources with a fact, each in the class
/// of the owners and labels it has - one class for every resource alike.
pub fn to_resource_classes(
    owners: &BTreeMap<String, BTreeSet<String>>,
    resource_labels: &BTreeMap<String, BTreeSet<String>>,
) -> Facts {
    let keys: BTreeSet<&String> = owners.keys().chain(resource_labels.keys()).collect();
    let mut class_by_shape: HashMap<String, u32> = HashMap::new();
    let mut facts = Facts::default();
    for key in keys {
        let key_owners: Vec<String> = owners
            .get(key)
            .map(|o| o.iter().cloned().collect())
            .unwrap_or_default();
        let labels: Vec<String> = resource_labels
            .get(key)
            .map(|l| l.iter().cloned().collect())
            .unwrap_or_default();
        if key_owners.is_empty() && labels.is_empty() {
            continue;
        }
        let shape = format!("{}|{}", key_owners.join(","), labels.join(","));
        let index = match class_by_shape.get(&shape) {
            Some(index) => *index,
            None => {
                facts.class_owners.push(key_owners.join(","));
                facts.class_labels.push(labels);
                let index = u32::try_from(facts.class_owners.len()).unwrap_or(u32::MAX);
                class_by_shape.insert(shape, index);
                index
            }
        };
        facts.resource_hashes.push(hash_resource_key(key));
        facts.resource_classes.push(index);
    }
    facts
}

fn texts(statement: &mut Statement, values: &[String]) {
    statement.push_text_array_param(values, ParamOptions::hex());
}

fn text(statement: &mut Statement, value: &str) {
    statement.push_text_param(value, ParamOptions::plain());
}

fn lower_all(values: &[String]) -> Vec<String> {
    values.iter().map(|v| v.to_lowercase()).collect()
}

/// `anyOf`: `0` for none.
fn any_of(parts: Vec<Statement>) -> Statement {
    let mut joined = Statement::new();
    if parts.is_empty() {
        joined.push_sql("0");
        return joined;
    }
    joined.push_sql("(");
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            joined.push_sql(" OR ");
        }
        joined.push_sql("(").append(part).push_sql(")");
    }
    joined.push_sql(")");
    joined
}

/// `allOf`: `1` for none.
fn all_of(parts: Vec<Statement>) -> Statement {
    let mut joined = Statement::new();
    if parts.is_empty() {
        joined.push_sql("1");
        return joined;
    }
    joined.push_sql("(");
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            joined.push_sql(" AND ");
        }
        joined.push_sql("(").append(part).push_sql(")");
    }
    joined.push_sql(")");
    joined
}

fn field_text(condition: &Condition) -> Statement {
    let mut statement = Statement::new();
    match condition.field {
        Field::Account => {
            statement.push_sql("lowerUTF8(toString(cloudAccountId))");
        }
        Field::Provider => {
            statement.push_sql("lowerUTF8(provider)");
        }
        Field::Service => {
            statement.push_sql("lowerUTF8(service)");
        }
        Field::Region => {
            statement.push_sql("lowerUTF8(region)");
        }
        Field::Resource => {
            statement.push_sql("lowerUTF8(resourceId)");
        }
        Field::Tag => {
            statement.push_sql("lowerUTF8(tags[");
            text(&mut statement, condition.key.as_deref().unwrap_or_default());
            statement.push_sql("])");
        }
        Field::OwnerTeam => {
            statement.push_sql("ownerTeam");
        }
        _ => {
            statement.push_sql("''");
        }
    }
    statement
}

fn text_matches_any(condition: &Condition) -> Statement {
    let values = lower_all(&condition.values);
    let field = field_text(condition);
    let mut statement = Statement::new();
    match condition.operator {
        Operator::Is | Operator::IsNot => {
            statement.push_sql("has(");
            texts(&mut statement, &values);
            statement.push_sql(", ").append(&field).push_sql(")");
        }
        Operator::Contains | Operator::DoesNotContain => {
            statement
                .push_sql("multiSearchAnyCaseInsensitiveUTF8(")
                .append(&field)
                .push_sql(", ");
            texts(&mut statement, &values);
            statement.push_sql(")");
        }
        Operator::StartsWith => {
            statement
                .push_sql("arrayExists(v -> startsWith(")
                .append(&field)
                .push_sql(", v), ");
            texts(&mut statement, &values);
            statement.push_sql(")");
        }
        Operator::EndsWith => {
            statement
                .push_sql("arrayExists(v -> endsWith(")
                .append(&field)
                .push_sql(", v), ");
            texts(&mut statement, &values);
            statement.push_sql(")");
        }
        Operator::Exists | Operator::DoesNotExist => {
            statement.push_sql("0");
        }
    }
    statement
}

/// `conditionPredicate`: whether a cost meets one condition.
pub fn condition_predicate(condition: &Condition, facts: &Facts) -> Statement {
    let holds = match condition.field {
        Field::Label => {
            let asked: BTreeSet<String> = lower_all(&condition.values).into_iter().collect();
            let classes: Vec<String> = facts
                .class_labels
                .iter()
                .enumerate()
                .filter(|(_, labels)| labels.iter().any(|label| asked.contains(label)))
                .map(|(index, _)| (index + 1).to_string())
                .collect();
            let accounts: Vec<String> = facts
                .account_labels
                .iter()
                .filter(|(_, labels)| labels.iter().any(|label| asked.contains(label)))
                .map(|(account, _)| account.clone())
                .collect();
            let mut parts = Vec::new();
            if !classes.is_empty() {
                let mut part = Statement::new();
                part.push_sql("has(");
                texts(&mut part, &classes);
                part.push_sql(", toString(factClass))");
                parts.push(part);
            }
            if !accounts.is_empty() {
                let mut part = Statement::new();
                part.push_sql("has(");
                texts(&mut part, &accounts);
                part.push_sql(", lowerUTF8(toString(cloudAccountId)))");
                parts.push(part);
            }
            any_of(parts)
        }
        Field::Environment => {
            let asked: BTreeSet<String> = lower_all(&condition.values).into_iter().collect();
            any_of(
                facts
                    .environments
                    .iter()
                    .filter(|environment| asked.contains(&environment.id))
                    .map(environment_predicate)
                    .collect(),
            )
        }
        Field::App => {
            let asked: BTreeSet<String> = lower_all(&condition.values).into_iter().collect();
            any_of(
                facts
                    .apps
                    .iter()
                    .filter(|app| asked.contains(&app.id))
                    .map(|app| app_predicate(app, facts))
                    .collect(),
            )
        }
        _ if matches!(
            condition.operator,
            Operator::Exists | Operator::DoesNotExist
        ) =>
        {
            let mut statement = Statement::new();
            statement.push_sql("tags[");
            text(&mut statement, condition.key.as_deref().unwrap_or_default());
            statement.push_sql("] != ''");
            statement
        }
        _ => text_matches_any(condition),
    };
    if condition.operator.is_negated() {
        let mut negated = Statement::new();
        negated.push_sql("NOT (").append(&holds).push_sql(")");
        negated
    } else {
        holds
    }
}

/// `rulesPredicate`: whether a cost meets any rule - all of its conditions.
pub fn rules_predicate(rules: &[Rule], facts: &Facts) -> Statement {
    any_of(
        rules
            .iter()
            .map(|rule| {
                if rule.conditions.is_empty() {
                    let mut none = Statement::new();
                    none.push_sql("0");
                    none
                } else {
                    all_of(
                        rule.conditions
                            .iter()
                            .map(|condition| condition_predicate(condition, facts))
                            .collect(),
                    )
                }
            })
            .collect(),
    )
}

/// `environmentPredicate`: whether a cost is an App Platforms environment's - in its account,
/// in its Region (or with none, of the account's only environment of its platform), and of
/// its platform's services or, on Elastic Beanstalk, carrying Elastic Beanstalk's tag.
pub fn environment_predicate(environment: &EnvironmentFact) -> Statement {
    let mut statement = Statement::new();
    statement.push_sql("lowerUTF8(accountId) = ");
    text(&mut statement, &environment.account_id);
    statement.push_sql(" AND (lowerUTF8(region) = ");
    text(&mut statement, &environment.region);
    statement.push_sql(if environment.is_only_of_platform_in_account {
        " OR region = '')"
    } else {
        ")"
    });
    if environment.is_elastic_beanstalk {
        statement.push_sql(" AND tags[");
        text(&mut statement, ELASTIC_BEANSTALK_ENVIRONMENT_TAG);
        statement.push_sql("] != ''");
        return statement;
    }
    let services = if environment.services.is_empty() {
        vec![String::new()]
    } else {
        environment.services.clone()
    };
    statement.push_sql(" AND has(");
    texts(&mut statement, &services);
    statement.push_sql(", lowerUTF8(service))");
    statement
}

/// `appPredicate`: whether a cost is an app's - its environment's, and billed to one of its
/// resources or, on Elastic Beanstalk, tagged with its environment's name.
fn app_predicate(app: &AppFact, facts: &Facts) -> Statement {
    let Some(environment) = facts
        .environments
        .iter()
        .find(|candidate| candidate.id == app.environment_id)
    else {
        return any_of(Vec::new());
    };
    if environment.is_elastic_beanstalk {
        let mut tagged = Statement::new();
        tagged.push_sql("lowerUTF8(tags[");
        text(&mut tagged, ELASTIC_BEANSTALK_ENVIRONMENT_TAG);
        tagged.push_sql("]) = ");
        text(
            &mut tagged,
            app.elastic_beanstalk_name.as_deref().unwrap_or_default(),
        );
        return all_of(vec![environment_predicate(environment), tagged]);
    }
    if app.resource_ids.is_empty() {
        return any_of(Vec::new());
    }
    let mut billed = Statement::new();
    billed.push_sql("has(");
    texts(&mut billed, &app.resource_ids);
    billed.push_sql(", lowerUTF8(resourceId))");
    all_of(vec![environment_predicate(environment), billed])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rules_read_as_node_reads_them() -> Result<(), String> {
        let rules = read_rules(Some(&json!([
            {"conditions": [
                {"field": "service", "operator": "is", "values": [" Amazon EC2 ", "amazon ec2", "Amazon S3"]},
                {"field": "tag", "operator": "exists", "key": " team "},
                {"field": "provider", "operator": "isNot", "values": ["AWS"]},
            ]}
        ])))?;
        let conditions = rules
            .first()
            .map(|r| r.conditions.clone())
            .unwrap_or_default();
        assert_eq!(
            conditions.first().map(|c| c.values.clone()),
            Some(vec!["Amazon EC2".to_string(), "Amazon S3".to_string()])
        );
        assert_eq!(
            conditions.get(1).and_then(|c| c.key.clone()),
            Some("team".to_string())
        );
        assert_eq!(
            conditions.get(2).map(|c| c.values.clone()),
            Some(vec!["aws".to_string()])
        );
        assert_eq!(read_rules(None)?, Vec::new());
        Ok(())
    }

    #[test]
    fn a_malformed_rule_is_refused_with_its_problem() {
        assert_eq!(
            read_rules(Some(&json!({"conditions": []}))),
            Err("A cost group's rules must be a list. Send each rule as an object with its conditions.".to_string())
        );
        assert_eq!(
            read_rules(Some(&json!([{"conditions": []}]))),
            Err("Rule 1 has no conditions. Add a condition, or remove the rule.".to_string())
        );
        assert_eq!(
            read_rules(Some(&json!([{"conditions": [{"field": "account", "operator": "is", "values": ["web"]}]}]))),
            Err("Rule 1, condition 1 has a value that is not an ID. Pick the account from the list.".to_string())
        );
        assert_eq!(
            read_rules(Some(&json!([{"conditions": [{"field": "service", "operator": "exists"}]}]))),
            Err("Rule 1, condition 1 cannot use that operator on service. Use one of: is, isNot, contains, doesNotContain, startsWith, endsWith.".to_string())
        );
        assert_eq!(
            read_rules(Some(
                &json!([{"conditions": [{"field": "provider", "operator": "is", "values": ["ibm"]}]}])
            )),
            Err("Rule 1, condition 1: the cloud is aws, azure or gcp.".to_string())
        );
    }

    #[test]
    fn a_resource_hashes_as_clickhouse_hashes_it() {
        // MD5("i-0abc") = 5c1b... upper-cased, first 16 digits.
        let hash = hash_resource_key("i-0abc");
        assert_eq!(hash.len(), 16);
        assert!(hash
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_lowercase()));
        assert_eq!(
            resource_key("azure", " /Subscriptions/X "),
            "/subscriptions/x"
        );
        assert_eq!(resource_key("aws", " i-0ABC "), "i-0ABC");
    }

    #[test]
    fn resources_alike_share_a_class() {
        let owners = BTreeMap::from([
            ("a".to_string(), BTreeSet::from(["t1".to_string()])),
            ("b".to_string(), BTreeSet::from(["t1".to_string()])),
            (
                "c".to_string(),
                BTreeSet::from(["t1".to_string(), "t2".to_string()]),
            ),
        ]);
        let facts = to_resource_classes(&owners, &BTreeMap::new());
        assert_eq!(facts.resource_classes, vec![1, 1, 2]);
        assert_eq!(
            facts.class_owners,
            vec!["t1".to_string(), "t1,t2".to_string()]
        );
    }

    fn environment_row(id: &str, platform: &str, account: &str, region: &str) -> EnvironmentRow {
        EnvironmentRow {
            id: id.to_string(),
            platform: platform.to_string(),
            account_id: account.to_string(),
            region: region.to_string(),
        }
    }

    fn platform_row(service: &str, region: &str, resource: &str) -> PlatformResourceRow {
        PlatformResourceRow {
            account_id: "111122223333".to_string(),
            region: region.to_string(),
            service: service.to_string(),
            resource_id: resource.to_string(),
        }
    }

    #[test]
    fn environments_read_as_node_reads_them() {
        let facts = to_environment_facts(&[
            environment_row("ENV-A", "aws_app_runner", " 111122223333 ", "EU-West-1"),
            environment_row("env-b", "aws_app_runner", "111122223333", "us-east-1"),
            environment_row(
                "env-c",
                "aws_elastic_beanstalk",
                "111122223333",
                "us-east-1",
            ),
            environment_row("env-d", "", "111122223333", "us-east-1"),
        ]);
        assert_eq!(facts.len(), 3);
        let first = &facts[0];
        assert_eq!(first.id, "env-a");
        assert_eq!(first.account_id, "111122223333");
        assert_eq!(first.region, "eu-west-1");
        assert_eq!(first.services, vec!["aws app runner".to_string()]);
        assert!(!first.is_only_of_platform_in_account);
        let beanstalk = &facts[2];
        assert!(beanstalk.is_elastic_beanstalk);
        assert!(beanstalk.services.is_empty());
        assert!(beanstalk.is_only_of_platform_in_account);
    }

    #[test]
    fn a_platform_row_is_of_the_environment_in_its_region_or_the_only_one() {
        let environments = to_environment_facts(&[
            environment_row("east", "aws_app_runner", "111122223333", "us-east-1"),
            environment_row("ecs", "aws_ecs", "111122223333", "eu-west-1"),
        ]);
        let found = |row: PlatformResourceRow| {
            find_environment(&row, &environments).map(|environment| environment.id.clone())
        };
        assert_eq!(
            found(platform_row("AWS App Runner", "us-east-1", "x")),
            Some("east".to_string())
        );
        assert_eq!(
            found(platform_row("AWS App Runner", "us-west-2", "x")),
            None
        );
        assert_eq!(
            found(platform_row("AWS App Runner", "", "x")),
            Some("east".to_string())
        );
        assert_eq!(found(platform_row("Amazon EC2", "us-east-1", "x")), None);
    }

    #[test]
    fn an_app_takes_the_resources_its_platform_bills_it_under() {
        let environments = to_environment_facts(&[
            environment_row("run", "aws_app_runner", "111122223333", "us-east-1"),
            environment_row("eb", "aws_elastic_beanstalk", "111122223333", "us-east-1"),
        ]);
        let apps = vec![
            AppRow {
                id: "APP-1".to_string(),
                environment_id: "RUN".to_string(),
                name: "Checkout".to_string(),
                group_name: None,
            },
            AppRow {
                id: "app-2".to_string(),
                environment_id: "eb".to_string(),
                name: "web".to_string(),
                group_name: Some(" Prod-Web ".to_string()),
            },
            AppRow {
                id: "app-3".to_string(),
                environment_id: "gone".to_string(),
                name: "x".to_string(),
                group_name: None,
            },
        ];
        assert!(apps_need_platform_rows(&apps, &environments));
        assert!(!apps_need_platform_rows(&apps[1..], &environments));
        let rows = vec![
            platform_row(
                "AWS App Runner",
                "us-east-1",
                "arn:aws:apprunner:us-east-1:111122223333:service/checkout/0123",
            ),
            platform_row(
                "AWS App Runner",
                "us-east-1",
                "arn:aws:apprunner:us-east-1:111122223333:service/other/0456",
            ),
            platform_row(
                "AWS App Runner",
                "eu-west-1",
                "arn:aws:apprunner:eu-west-1:111122223333:service/checkout/0789",
            ),
        ];
        let facts = to_app_facts(&apps, &environments, &rows);
        assert_eq!(
            facts[0],
            AppFact {
                id: "app-1".to_string(),
                environment_id: "run".to_string(),
                resource_ids: vec![
                    "arn:aws:apprunner:us-east-1:111122223333:service/checkout/0123".to_string()
                ],
                elastic_beanstalk_name: None,
            }
        );
        assert_eq!(facts[1].elastic_beanstalk_name.as_deref(), Some("prod-web"));
        assert!(facts[2].resource_ids.is_empty());
    }

    #[test]
    fn an_environment_condition_names_its_account_region_and_services() -> Result<(), String> {
        let rules = read_rules(Some(&json!([{"conditions": [
            {"field": "environment", "operator": "is", "values": ["0B6F3F9E-4D6C-4F43-9A8E-3C2F1D0E9B7A"]}
        ]}])))?;
        let facts = Facts {
            environments: to_environment_facts(&[environment_row(
                "0b6f3f9e-4d6c-4f43-9a8e-3c2f1d0e9b7a",
                "aws_ecs",
                "111122223333",
                "us-east-1",
            )]),
            ..Facts::default()
        };
        let statement = rules_predicate(&rules, &facts);
        assert!(statement.sql.contains("lowerUTF8(accountId) = "));
        assert!(statement.sql.contains(" OR region = '')"));
        assert!(statement.sql.contains(", lowerUTF8(service))"));
        // An environment the project does not have matches nothing.
        let none = rules_predicate(&rules, &Facts::default());
        assert_eq!(none.sql, "((((0))))");
        Ok(())
    }

    #[test]
    fn field_names_operators_label_app_and_eb_predicates_cover_all_branches() -> Result<(), String>
    {
        for (field, name) in [
            (Field::Account, "account"),
            (Field::Provider, "provider"),
            (Field::Service, "service"),
            (Field::Region, "region"),
            (Field::Resource, "resource"),
            (Field::Tag, "tag"),
            (Field::OwnerTeam, "ownerTeam"),
            (Field::Label, "label"),
            (Field::Environment, "environment"),
            (Field::App, "app"),
            (Field::KubernetesCluster, "kubernetesCluster"),
            (Field::KubernetesNamespace, "kubernetesNamespace"),
        ] {
            assert_eq!(field.as_str(), name);
            assert_eq!(Field::read(name), Some(field));
        }
        assert_eq!(Field::read("unknown"), None);

        // Text operators: startsWith, endsWith, contains, doesNotContain, exists, doesNotExist
        let text_rules = read_rules(Some(&json!([
            {
                "conditions": [
                    { "field": "service", "operator": "startsWith", "values": ["Amazon"] },
                    { "field": "region", "operator": "endsWith", "values": ["east-1"] },
                    { "field": "resource", "operator": "contains", "values": ["prod"] },
                    { "field": "kubernetesNamespace", "operator": "doesNotContain", "values": ["kube"] },
                    { "field": "tag", "operator": "doesNotExist", "key": "temp" }
                ]
            }
        ])))?;
        let text_sql = rules_predicate(&text_rules, &Facts::default()).sql;
        assert!(text_sql.contains("startsWith("));
        assert!(text_sql.contains("endsWith("));
        assert!(text_sql.contains("multiSearchAnyCaseInsensitiveUTF8("));
        assert!(text_sql.contains("NOT ("));

        // Label predicate matching both resource class_labels and account_labels
        let lbl_id = "11111111-1111-4000-8000-000000000001";
        let env_eb_id = "22222222-2222-4000-8000-000000000001";
        let env_run_id = "22222222-2222-4000-8000-000000000002";
        let app_eb_id = "33333333-3333-4000-8000-000000000001";
        let app_run_id = "33333333-3333-4000-8000-000000000002";
        let app_empty_id = "33333333-3333-4000-8000-000000000003";
        let app_orphan_id = "33333333-3333-4000-8000-000000000004";

        let mut facts = Facts {
            class_labels: vec![vec![lbl_id.to_string()]],
            account_labels: BTreeMap::from([("acct-1".to_string(), vec![lbl_id.to_string()])]),
            environments: vec![
                EnvironmentFact {
                    id: env_eb_id.to_string(),
                    platform: ELASTIC_BEANSTALK.to_string(),
                    account_id: "1111".to_string(),
                    region: "us-east-1".to_string(),
                    services: Vec::new(),
                    is_elastic_beanstalk: true,
                    is_only_of_platform_in_account: false,
                },
                EnvironmentFact {
                    id: env_run_id.to_string(),
                    platform: "aws_app_runner".to_string(),
                    account_id: "1111".to_string(),
                    region: "us-west-2".to_string(),
                    services: Vec::new(),
                    is_elastic_beanstalk: false,
                    is_only_of_platform_in_account: true,
                },
            ],
            apps: vec![
                AppFact {
                    id: app_eb_id.to_string(),
                    environment_id: env_eb_id.to_string(),
                    resource_ids: Vec::new(),
                    elastic_beanstalk_name: Some("eb-prod".to_string()),
                },
                AppFact {
                    id: app_run_id.to_string(),
                    environment_id: env_run_id.to_string(),
                    resource_ids: vec!["res-1".to_string()],
                    elastic_beanstalk_name: None,
                },
                AppFact {
                    id: app_empty_id.to_string(),
                    environment_id: env_run_id.to_string(),
                    resource_ids: Vec::new(),
                    elastic_beanstalk_name: None,
                },
                AppFact {
                    id: app_orphan_id.to_string(),
                    environment_id: "missing-env".to_string(),
                    resource_ids: vec!["res-2".to_string()],
                    elastic_beanstalk_name: None,
                },
            ],
            ..Facts::default()
        };
        let complex_rules = read_rules(Some(&json!([
            { "conditions": [{ "field": "label", "operator": "is", "values": [lbl_id] }] },
            { "conditions": [{ "field": "environment", "operator": "is", "values": [env_eb_id, env_run_id] }] },
            { "conditions": [{ "field": "app", "operator": "is", "values": [app_eb_id, app_run_id, app_empty_id, app_orphan_id] }] }
        ])))?;
        let complex_sql = rules_predicate(&complex_rules, &facts).sql;
        assert!(complex_sql.contains("toString(factClass)"));
        assert!(complex_sql.contains("lowerUTF8(toString(cloudAccountId))"));
        assert!(complex_sql.contains("lowerUTF8(resourceId)"));
        assert!(complex_sql.contains("lowerUTF8(tags["));

        // Rule with empty conditions produces "0"
        let empty_rule = vec![Rule {
            conditions: Vec::new(),
        }];
        assert!(rules_predicate(&empty_rule, &facts).sql.contains('0'));
        facts.environments.clear();
        assert!(rules_predicate(&complex_rules, &facts)
            .sql
            .contains("factClass"));

        // rules_json round-trip (with tag key and without)
        let tag_rules = read_rules(Some(&json!([
            { "conditions": [
                { "field": "tag", "operator": "is", "key": "env", "values": ["prod"] },
                { "field": "service", "operator": "is", "values": ["EC2"] }
            ] }
        ])))?;
        let serialized = rules_json(&tag_rules);
        assert_eq!(serialized[0]["conditions"][0]["key"], "env");
        assert!(serialized[0]["conditions"][1].get("key").is_none());
        Ok(())
    }
}
